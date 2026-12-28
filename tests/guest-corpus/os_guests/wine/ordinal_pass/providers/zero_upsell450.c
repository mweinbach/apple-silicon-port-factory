/* Dynamic Win64 guest test for wer.dll!WerpShowUpsellUI.
 *
 * Verified retail AMD64 PE/PDB evidence:
 * - Win7 RTM (6.1.7600.16385) x64 wer.dll (MSDL 4A5BE0817c000, wer.pdb
 *   73B967D92AC143868AFF9F21BDFA12A22) #70 RVA 0x354cc -> werui.dll!WerUIShowUpsell.
 * - Win8 RTM (6.2.9200.16384) x64 wer.dll (MSDL 501081CC6e000, wer.pdb
 *   78387D764F934E009F06708FEB413F182) #72 RVA 0xda44 -> werui.dll!WerUIShowUpsell.
 * - Win8.1 (6.3.9600.17415) x64 wer.dll (MSDL 54503B1284000, wer.pdb
 *   7EF9FEE536B241539C3DB3634F07E4A92) #75 RVA 0x29b20 -> werui.dll!WerUIShowUpsell.
 * - Win10 TH1 (10.0.10240.18215) x64 werui.dll (MSDL 5CCBDF7474000, WerUi.pdb
 *   05E0BD73F02F434CB1E5946AF2E4B5EB1) #8 RVA 0x165f0:
 *   HRESULT WINAPI WerUIShowUpsell(HWND hwndParent, BOOL *pbAccepted)
 *   validates non-NULL hwndParent & pbAccepted (E_INVALIDARG), presents a
 *   modal two-choice prompt (IDOK=1 accept, IDCANCEL=2 decline), outputs
 *   *pbAccepted = (chosen == 1), and performs zero enrollment, upload, or
 *   registry/system changes.
 *
 * Strictly guest-local; drives genuine modal controls via WH_CALLWNDPROC in
 * headless mode and restores all hooks, windows, memory, and DLLs.
 */
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                                  0x4000u
#define GET(lib, type, name)                                         \
    type p##name = (type)(void *)GetProcAddress((lib), #name);       \
    CHECK(p##name != NULL)

#define G_HR_FROM_WIN32(x)                           ((HRESULT)(0x80070000u | ((DWORD)(x) & 0xFFFFu)))

#define G_E_POINTER                                  ((HRESULT)0x80004003u)
#define G_E_INVALIDARG                               ((HRESULT)0x80070057u)
#define G_HR_INVALID_DATA                            G_HR_FROM_WIN32(13u)
#define G_HR_BUSY                                    G_HR_FROM_WIN32(170u)
#define G_HR_INVALID_WINDOW_HANDLE                   G_HR_FROM_WIN32(1400u)
#define G_HR_WINDOW_OF_OTHER_THREAD                  G_HR_FROM_WIN32(1408u)
#define G_HR_REQUIRES_INTERACTIVE_WINSTATION         G_HR_FROM_WIN32(1459u)

#define G_WH_CALLWNDPROC                             4
#define G_WM_CLOSE                                   0x0010u
#define G_WM_SHOWWINDOW                              0x0018u
#define G_WM_COMMAND                                 0x0111u
#define G_BM_CLICK                                   0x00F5u

#define G_IDOK                                       1
#define G_IDCANCEL                                   2
#define G_IDC_UPSELL_INSTRUCTION                     0x0108
#define G_IDC_UPSELL_CONTENT                         0x0109

#define SENTINEL_BOOL                                ((BOOL)0x5A5A1234u)

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT Win64 size");

typedef HRESULT (WINAPI *fn_WerpShowUpsellUI)(HWND, BOOL *);

typedef ATOM    (WINAPI *fn_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetDlgCtrlID)(HWND);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef UINT    (WINAPI *fn_GetDlgItemTextW)(HWND, int, LPWSTR, int);
typedef HWND    (WINAPI *fn_GetFocus)(void);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_EndDialog)(HWND, INT_PTR);
typedef LONG    (WINAPI *fn_RegGetValueW)(HKEY, LPCWSTR, LPCWSTR, DWORD, LPDWORD, PVOID, LPDWORD);

static fn_WerpShowUpsellUI g_WerpShowUpsellUI;
static fn_DefWindowProcW   g_DefWindowProcW;
static fn_RegisterClassExW g_RegisterClassExW;
static fn_UnregisterClassW g_UnregisterClassW;
static fn_CreateWindowExW  g_CreateWindowExW;
static fn_DestroyWindow    g_DestroyWindow;
static fn_IsWindowEnabled  g_IsWindowEnabled;
static fn_CallNextHookEx   g_CallNextHookEx;
static fn_GetDlgItem       g_GetDlgItem;
static fn_GetDlgCtrlID     g_GetDlgCtrlID;
static fn_GetWindowTextW   g_GetWindowTextW;
static fn_GetDlgItemTextW  g_GetDlgItemTextW;
static fn_GetFocus         g_GetFocus;
static fn_PostMessageW     g_PostMessageW;
static fn_EndDialog        g_EndDialog;

static LRESULT CALLBACK owner_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_DefWindowProcW(hwnd, msg, wp, lp);
}

/* ---- Cross-thread owner probe ---- */

typedef struct {
    HANDLE ready_ev;
    HANDLE stop_ev;
    HWND   hwnd;
} ForeignOwnerCtx;

static DWORD WINAPI foreign_owner_thread(LPVOID param) {
    ForeignOwnerCtx *ctx = (ForeignOwnerCtx *)param;
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = owner_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroUpsell450ForeignCls";
    g_RegisterClassExW(&wc);

    ctx->hwnd = g_CreateWindowExW(
        0, wc.lpszClassName, L"ZeroUpsell450Foreign", WS_POPUP | WS_VISIBLE,
        0, 0, 120, 60, NULL, NULL, wc.hInstance, NULL
    );
    SetEvent(ctx->ready_ev);
    WaitForSingleObject(ctx->stop_ev, 5000u);

    if (ctx->hwnd != NULL) {
        g_DestroyWindow(ctx->hwnd);
    }
    g_UnregisterClassW(wc.lpszClassName, wc.hInstance);
    return 0u;
}

/* ---- Guest WH_CALLWNDPROC modal driver ---- */

enum {
    MODE_ACCEPT_WITH_PROBES = 1,
    MODE_CLICK_CANCEL       = 2,
    MODE_WM_CLOSE           = 3,
    MODE_DESTROY_OWNER      = 4,
    MODE_HEAP_FREE_OUT      = 5,
    MODE_PROTECT_RO_OUT     = 6,
    MODE_VIRTUAL_FREE_OUT   = 7,
    MODE_HIDE_DIALOG        = 8,
    MODE_SPOOF_ENDDIALOG    = 9,
};

static int     g_mode              = 0;
static BOOL    g_armed             = FALSE;
static int     g_shown_count       = 0;
static HWND    g_check_owner       = NULL;
static HWND    g_destroy_target    = NULL;
static HANDLE  g_free_heap         = NULL;
static void   *g_mut_out_ptr       = NULL;

static BOOL    g_cap_has_instr     = FALSE;
static BOOL    g_cap_has_content   = FALSE;
static BOOL    g_cap_has_ok        = FALSE;
static BOOL    g_cap_has_cancel    = FALSE;
static BOOL    g_cap_owner_dis     = FALSE;
static int     g_cap_focus_id      = 0;
static HRESULT g_cap_re_hr         = 0;
static BOOL    g_cap_re_out        = 0;
static WCHAR   g_cap_title[256];
static WCHAR   g_cap_instr[256];
static WCHAR   g_cap_content[512];
static WCHAR   g_cap_ok[128];
static WCHAR   g_cap_cancel[128];

static void arm_driver(int mode) {
    g_mode            = mode;
    g_shown_count     = 0;
    g_cap_has_instr   = FALSE;
    g_cap_has_content = FALSE;
    g_cap_has_ok      = FALSE;
    g_cap_has_cancel  = FALSE;
    g_cap_owner_dis   = FALSE;
    g_cap_focus_id    = 0;
    g_cap_re_hr       = 0;
    g_cap_re_out      = 0;
    g_cap_title[0]    = 0;
    g_cap_instr[0]    = 0;
    g_cap_content[0]  = 0;
    g_cap_ok[0]       = 0;
    g_cap_cancel[0]   = 0;
    g_armed           = TRUE;
}

static LRESULT CALLBACK driver_hook(int code, WPARAM wp, LPARAM lp) {
    if (code >= 0 && lp != 0 && g_armed) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(const void *)lp;
        if (cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0) {
            HWND hdlg = cwp->hwnd;
            HWND hinstr = g_GetDlgItem(hdlg, G_IDC_UPSELL_INSTRUCTION);
            if (hinstr != NULL) {
                g_armed = FALSE;
                g_shown_count++;

                HWND hcontent = g_GetDlgItem(hdlg, G_IDC_UPSELL_CONTENT);
                HWND hok      = g_GetDlgItem(hdlg, G_IDOK);
                HWND hcancel  = g_GetDlgItem(hdlg, G_IDCANCEL);

                g_cap_has_instr   = (hinstr != NULL);
                g_cap_has_content = (hcontent != NULL);
                g_cap_has_ok      = (hok != NULL);
                g_cap_has_cancel  = (hcancel != NULL);

                g_GetWindowTextW(hdlg, g_cap_title, 255);
                g_GetDlgItemTextW(hdlg, G_IDC_UPSELL_INSTRUCTION, g_cap_instr, 255);
                g_GetDlgItemTextW(hdlg, G_IDC_UPSELL_CONTENT, g_cap_content, 511);
                g_GetDlgItemTextW(hdlg, G_IDOK, g_cap_ok, 127);
                g_GetDlgItemTextW(hdlg, G_IDCANCEL, g_cap_cancel, 127);

                HWND hfocus = g_GetFocus();
                g_cap_focus_id = hfocus ? g_GetDlgCtrlID(hfocus) : 0;

                if (g_check_owner != NULL) {
                    g_cap_owner_dis = !g_IsWindowEnabled(g_check_owner);
                }

                switch (g_mode) {
                case MODE_ACCEPT_WITH_PROBES: {
                    BOOL re_out = SENTINEL_BOOL;
                    g_cap_re_hr = g_WerpShowUpsellUI(g_check_owner, &re_out);
                    g_cap_re_out = re_out;
                    /* Spoofed WM_COMMAND with mismatched lParam must be ignored. */
                    if (hcancel != NULL) {
                        g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDOK, (LPARAM)hcancel);
                    }
                    if (hok != NULL) {
                        g_PostMessageW(hok, G_BM_CLICK, 0u, 0);
                    } else {
                        g_PostMessageW(hdlg, G_WM_CLOSE, 0u, 0);
                    }
                    break;
                }
                case MODE_CLICK_CANCEL:
                    if (hcancel != NULL) {
                        g_PostMessageW(hcancel, G_BM_CLICK, 0u, 0);
                    } else {
                        g_PostMessageW(hdlg, G_WM_CLOSE, 0u, 0);
                    }
                    break;
                case MODE_WM_CLOSE:
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0u, 0);
                    break;
                case MODE_DESTROY_OWNER:
                    if (g_destroy_target != NULL) {
                        g_DestroyWindow(g_destroy_target);
                        g_destroy_target = NULL;
                    }
                    if (hok != NULL) {
                        g_PostMessageW(hok, G_BM_CLICK, 0u, 0);
                    }
                    break;
                case MODE_HEAP_FREE_OUT:
                    if (g_free_heap != NULL && g_mut_out_ptr != NULL) {
                        HeapFree(g_free_heap, 0u, g_mut_out_ptr);
                        g_mut_out_ptr = NULL;
                    }
                    if (hok != NULL) {
                        g_PostMessageW(hok, G_BM_CLICK, 0u, 0);
                    }
                    break;
                case MODE_PROTECT_RO_OUT:
                    if (g_mut_out_ptr != NULL) {
                        DWORD old_p = 0u;
                        VirtualProtect(g_mut_out_ptr, PAGE_STRIDE, PAGE_READONLY, &old_p);
                    }
                    if (hok != NULL) {
                        g_PostMessageW(hok, G_BM_CLICK, 0u, 0);
                    }
                    break;
                case MODE_VIRTUAL_FREE_OUT:
                    if (g_mut_out_ptr != NULL) {
                        VirtualFree(g_mut_out_ptr, 0u, MEM_RELEASE);
                        g_mut_out_ptr = NULL;
                    }
                    if (hok != NULL) {
                        g_PostMessageW(hok, G_BM_CLICK, 0u, 0);
                    }
                    break;
                case MODE_HIDE_DIALOG:
                    g_PostMessageW(hdlg, G_WM_SHOWWINDOW, 0u, 0);
                    break;
                case MODE_SPOOF_ENDDIALOG:
                    g_EndDialog(hdlg, G_IDOK);
                    break;
                default:
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0u, 0);
                    break;
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wp, lp);
}

int main(void) {
    HMODULE u32 = LoadLibraryA("user32.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    HMODULE wer = LoadLibraryA("wer.dll");
    CHECK(u32 != NULL && adv != NULL && wer != NULL);

    GET(wer, fn_WerpShowUpsellUI, WerpShowUpsellUI);
    GET(u32, fn_RegisterClassExW, RegisterClassExW);
    GET(u32, fn_UnregisterClassW, UnregisterClassW);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(u32, fn_DefWindowProcW, DefWindowProcW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetDlgCtrlID, GetDlgCtrlID);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_GetDlgItemTextW, GetDlgItemTextW);
    GET(u32, fn_GetFocus, GetFocus);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_EndDialog, EndDialog);
    GET(adv, fn_RegGetValueW, RegGetValueW);

    g_WerpShowUpsellUI = pWerpShowUpsellUI;
    g_RegisterClassExW = pRegisterClassExW;
    g_UnregisterClassW = pUnregisterClassW;
    g_CreateWindowExW  = pCreateWindowExW;
    g_DestroyWindow    = pDestroyWindow;
    g_DefWindowProcW   = pDefWindowProcW;
    g_IsWindowEnabled  = pIsWindowEnabled;
    g_CallNextHookEx   = pCallNextHookEx;
    g_GetDlgItem       = pGetDlgItem;
    g_GetDlgCtrlID     = pGetDlgCtrlID;
    g_GetWindowTextW   = pGetWindowTextW;
    g_GetDlgItemTextW  = pGetDlgItemTextW;
    g_GetFocus         = pGetFocus;
    g_PostMessageW     = pPostMessageW;
    g_EndDialog        = pEndDialog;

    static const WCHAR kWerKey[] = L"Software\\Microsoft\\Windows\\Windows Error Reporting";
    static const WCHAR kUpSellVal[] = L"UpSell";
    DWORD pre_upsell = 0u;
    DWORD pre_cb = sizeof(DWORD);
    BOOL had_pre_upsell = (pRegGetValueW(
        HKEY_CURRENT_USER, kWerKey, kUpSellVal, 0x00000010u, NULL, &pre_upsell, &pre_cb
    ) == ERROR_SUCCESS);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = owner_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroUpsell450OwnerCls";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND owner = pCreateWindowExW(
        0, wc.lpszClassName, L"ZeroUpsell450Owner", WS_POPUP | WS_VISIBLE,
        0, 0, 200, 100, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(owner != NULL);
    g_check_owner = owner;

    /* ------------------------------------------------------------------
     * 1. Negative pre-dialog validation (NULLs, bad owner, bad output
     *    pages, headless refusal, cross-thread owner).
     * ------------------------------------------------------------------ */
    BOOL accepted = SENTINEL_BOOL;
    CHECK(pWerpShowUpsellUI(NULL, &accepted) == G_E_INVALIDARG);
    CHECK(accepted == SENTINEL_BOOL);
    CHECK(pWerpShowUpsellUI(owner, NULL) == G_E_INVALIDARG);
    CHECK(pWerpShowUpsellUI(NULL, NULL) == G_E_INVALIDARG);

    CHECK(pWerpShowUpsellUI((HWND)(uintptr_t)0x12345678u, &accepted) == G_HR_INVALID_WINDOW_HANDLE);
    CHECK(accepted == SENTINEL_BOOL);

    /* Unwritable output pages (16 KB Apple Silicon stride). */
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 4u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(pages != NULL);
    BYTE *rw_page    = pages;
    BYTE *ro_page    = pages + PAGE_STRIDE;
    BYTE *guard_page = pages + PAGE_STRIDE * 2u;
    BYTE *noacc_page = pages + PAGE_STRIDE * 3u;
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(guard_page, PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &old_prot));
    CHECK(VirtualProtect(noacc_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    CHECK(pWerpShowUpsellUI(owner, (BOOL *)(void *)ro_page) == G_E_POINTER);
    CHECK(pWerpShowUpsellUI(owner, (BOOL *)(void *)guard_page) == G_E_POINTER);
    CHECK(pWerpShowUpsellUI(owner, (BOOL *)(void *)noacc_page) == G_E_POINTER);

    /* Headless without interactive GUI or WH_CALLWNDPROC driver must refuse honestly. */
    accepted = SENTINEL_BOOL;
    CHECK(pWerpShowUpsellUI(owner, &accepted) == G_HR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(accepted == SENTINEL_BOOL);
    CHECK(pIsWindowEnabled(owner));

    /* Cross-thread owner HWND rejected cleanly. */
    ForeignOwnerCtx fctx;
    memset(&fctx, 0, sizeof(fctx));
    fctx.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    fctx.stop_ev  = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(fctx.ready_ev != NULL && fctx.stop_ev != NULL);
    HANDLE hthr = CreateThread(NULL, 0u, foreign_owner_thread, &fctx, 0u, NULL);
    CHECK(hthr != NULL);
    CHECK(WaitForSingleObject(fctx.ready_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(fctx.hwnd != NULL);

    accepted = SENTINEL_BOOL;
    CHECK(pWerpShowUpsellUI(fctx.hwnd, &accepted) == G_HR_WINDOW_OF_OTHER_THREAD);
    CHECK(accepted == SENTINEL_BOOL);

    SetEvent(fctx.stop_ev);
    CHECK(WaitForSingleObject(hthr, 5000u) == WAIT_OBJECT_0);
    CloseHandle(hthr);
    CloseHandle(fctx.ready_ev);
    CloseHandle(fctx.stop_ev);

    /* ------------------------------------------------------------------
     * 2. Genuine modal guest choice via WH_CALLWNDPROC test driver.
     * ------------------------------------------------------------------ */
    HHOOK hhk = pSetWindowsHookExW(
        G_WH_CALLWNDPROC, (void *)driver_hook, NULL, GetCurrentThreadId()
    );
    CHECK(hhk != NULL);

    /* 2a. Positive accept via IDOK BM_CLICK into unaligned odd-offset slot + reentry probe. */
    memset(rw_page, 0xA5, 32u);
    BOOL *unaligned_out = (BOOL *)(void *)(rw_page + 3u);
    BOOL init_false = FALSE;
    memcpy(unaligned_out, &init_false, sizeof(BOOL));

    arm_driver(MODE_ACCEPT_WITH_PROBES);
    CHECK(pWerpShowUpsellUI(owner, unaligned_out) == S_OK);
    CHECK(g_shown_count == 1);
    CHECK(g_cap_has_instr && g_cap_has_content && g_cap_has_ok && g_cap_has_cancel);
    CHECK(g_cap_owner_dis && pIsWindowEnabled(owner));
    CHECK(g_cap_focus_id == G_IDOK);
    CHECK(wcscmp(g_cap_title, L"Windows Error Reporting") == 0);
    CHECK(wcslen(g_cap_instr) > 0u);
    CHECK(wcslen(g_cap_content) > 0u);
    CHECK(wcslen(g_cap_ok) > 0u);
    CHECK(wcslen(g_cap_cancel) > 0u);
    CHECK(g_cap_re_hr == G_HR_BUSY);
    CHECK(g_cap_re_out == SENTINEL_BOOL);

    BOOL got_accept = FALSE;
    memcpy(&got_accept, unaligned_out, sizeof(BOOL));
    CHECK(got_accept == TRUE);
    CHECK(rw_page[0] == 0xA5u && rw_page[1] == 0xA5u && rw_page[2] == 0xA5u);
    for (size_t i = 7u; i < 32u; ++i) {
        CHECK(rw_page[i] == 0xA5u);
    }

    /* 2b. Positive decline via IDCANCEL BM_CLICK -> S_OK, *pbAccepted = FALSE. */
    accepted = TRUE;
    arm_driver(MODE_CLICK_CANCEL);
    CHECK(pWerpShowUpsellUI(owner, &accepted) == S_OK);
    CHECK(g_shown_count == 1);
    CHECK(accepted == FALSE);
    CHECK(pIsWindowEnabled(owner));

    /* 2c. Positive dismiss via WM_CLOSE -> S_OK, *pbAccepted = FALSE. */
    accepted = TRUE;
    arm_driver(MODE_WM_CLOSE);
    CHECK(pWerpShowUpsellUI(owner, &accepted) == S_OK);
    CHECK(g_shown_count == 1);
    CHECK(accepted == FALSE);
    CHECK(pIsWindowEnabled(owner));

    /* ------------------------------------------------------------------
     * 3. Owner identity revalidation, output watches, and tamper checks
     *    across modal callbacks.
     * ------------------------------------------------------------------ */
    /* 3a. Owner destroyed during callback -> ERROR_INVALID_WINDOW_HANDLE, output untouched. */
    HWND doomed = pCreateWindowExW(
        0, wc.lpszClassName, L"ZeroUpsell450Doomed", WS_POPUP | WS_VISIBLE,
        0, 0, 120, 60, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(doomed != NULL);
    g_destroy_target = doomed;
    g_check_owner = doomed;
    accepted = SENTINEL_BOOL;
    arm_driver(MODE_DESTROY_OWNER);
    CHECK(pWerpShowUpsellUI(doomed, &accepted) == G_HR_INVALID_WINDOW_HANDLE);
    CHECK(g_shown_count == 1);
    CHECK(accepted == SENTINEL_BOOL);
    g_check_owner = owner;

    /* 3b. Output HeapAlloc block freed inside callback -> OutputSpan catches -> E_POINTER. */
    HANDLE heap = GetProcessHeap();
    CHECK(heap != NULL);
    BOOL *heap_out = (BOOL *)HeapAlloc(heap, 0u, sizeof(BOOL));
    CHECK(heap_out != NULL);
    *heap_out = SENTINEL_BOOL;
    g_free_heap = heap;
    g_mut_out_ptr = heap_out;
    arm_driver(MODE_HEAP_FREE_OUT);
    CHECK(pWerpShowUpsellUI(owner, heap_out) == G_E_POINTER);
    CHECK(g_shown_count == 1);

    /* 3c. Output VirtualAlloc page turned PAGE_READONLY inside callback -> E_POINTER. */
    BOOL *va_ro = (BOOL *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(va_ro != NULL);
    *va_ro = SENTINEL_BOOL;
    g_mut_out_ptr = va_ro;
    arm_driver(MODE_PROTECT_RO_OUT);
    CHECK(pWerpShowUpsellUI(owner, va_ro) == G_E_POINTER);
    CHECK(g_shown_count == 1);
    CHECK(*va_ro == SENTINEL_BOOL);
    CHECK(VirtualFree(va_ro, 0u, MEM_RELEASE));

    /* 3d. Output VirtualAlloc page released (VirtualFree) inside callback -> E_POINTER. */
    BOOL *va_free = (BOOL *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(va_free != NULL);
    *va_free = SENTINEL_BOOL;
    g_mut_out_ptr = va_free;
    arm_driver(MODE_VIRTUAL_FREE_OUT);
    CHECK(pWerpShowUpsellUI(owner, va_free) == G_E_POINTER);
    CHECK(g_shown_count == 1);

    /* 3e. External WM_SHOWWINDOW(FALSE) fails cleanly (no hang, no synthetic cancel). */
    accepted = SENTINEL_BOOL;
    arm_driver(MODE_HIDE_DIALOG);
    CHECK(pWerpShowUpsellUI(owner, &accepted) == G_HR_INVALID_DATA);
    CHECK(g_shown_count == 1);
    CHECK(accepted == SENTINEL_BOOL);

    /* 3f. External spoofed EndDialog(IDOK) bypassing control interaction is rejected. */
    accepted = SENTINEL_BOOL;
    arm_driver(MODE_SPOOF_ENDDIALOG);
    CHECK(pWerpShowUpsellUI(owner, &accepted) == G_HR_INVALID_DATA);
    CHECK(g_shown_count == 1);
    CHECK(accepted == SENTINEL_BOOL);

    /* 4. Zero guest enrollment/registry side effects. */
    DWORD post_upsell = 0u;
    DWORD post_cb = sizeof(DWORD);
    BOOL has_post_upsell = (pRegGetValueW(
        HKEY_CURRENT_USER, kWerKey, kUpSellVal, 0x00000010u, NULL, &post_upsell, &post_cb
    ) == ERROR_SUCCESS);
    CHECK(has_post_upsell == had_pre_upsell);
    if (had_pre_upsell) {
        CHECK(post_upsell == pre_upsell);
    }

    /* 5. Clean up hooks, windows, memory, and DLLs. */
    g_armed = FALSE;
    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(wer));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_upsell450");
    return 0;
}
