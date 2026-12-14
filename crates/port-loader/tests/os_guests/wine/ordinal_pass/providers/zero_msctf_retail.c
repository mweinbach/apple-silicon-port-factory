// Dynamic Win64 guest test for verified guest-local msctf.dll retail export:
//   TF_GetThreadFlags
// Cross-checks current-thread PID/tick stability, unaligned outputs with guard
// sentinels, nullable output subsets, live ITfLangBarMgr::ShowFloating and
// ITfThreadMgrEx::ActivateEx/Deactivate flag transitions, unknown/zero TID
// zeroing without clobbering GetLastError, bogus and read-only output pointer
// rejection, cross-thread query and post-exit cleanup, and withheld stub presence.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define TF_SFT_SHOWNORMAL             0x00000001u
#define TF_SFT_HIDDEN                 0x00000008u
#define TF_TMAE_UIELEMENTENABLEDONLY  0x00000002u
#define TF_TMF_IMMERSIVEMODE          0x40000000u

#define TF_TFLAG_LANGBAR_HIDDEN       0x00000001u
#define TF_TFLAG_IMMERSIVEMODE        0x00000004u
#define TF_TFLAG_UIELEMENTENABLEDONLY 0x10000000u

typedef BOOL    (WINAPI *fn_TF_GetThreadFlags)(DWORD, LPDWORD, LPDWORD, LPDWORD);
typedef HRESULT (WINAPI *fn_TF_CreateThreadMgr)(void **);
typedef HRESULT (WINAPI *fn_TF_CreateLangBarMgr)(void **);

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const void *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *Activate)(void *, DWORD *);
    HRESULT (WINAPI *Deactivate)(void *);
    HRESULT (WINAPI *CreateDocumentMgr)(void *, void **);
    HRESULT (WINAPI *EnumDocumentMgrs)(void *, void **);
    HRESULT (WINAPI *GetFocus)(void *, void **);
    HRESULT (WINAPI *SetFocus)(void *, void *);
    HRESULT (WINAPI *AssociateFocus)(void *, HWND, void *, void **);
    HRESULT (WINAPI *IsThreadFocus)(void *, BOOL *);
    HRESULT (WINAPI *GetFunctionProvider)(void *, const void *, void **);
    HRESULT (WINAPI *EnumFunctionProviders)(void *, void **);
    HRESULT (WINAPI *GetGlobalCompartment)(void *, void **);
    HRESULT (WINAPI *ActivateEx)(void *, DWORD *, DWORD);
    HRESULT (WINAPI *GetActiveFlags)(void *, DWORD *);
} TfThreadMgrExVtbl;
_Static_assert(sizeof(TfThreadMgrExVtbl) == 16 * sizeof(void *), "ITfThreadMgrEx vtable size");

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const void *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *AdviseEventSink)(void *, void *, HWND, DWORD, DWORD *);
    HRESULT (WINAPI *UnadviseEventSink)(void *, DWORD);
    HRESULT (WINAPI *GetThreadMarshalInterface)(void *, DWORD, DWORD, const void *, void **);
    HRESULT (WINAPI *GetThreadLangBarItemMgr)(void *, DWORD, void **, DWORD *);
    HRESULT (WINAPI *GetInputProcessorProfiles)(void *, DWORD, void **, DWORD *);
    HRESULT (WINAPI *RestoreLastFocus)(void *, DWORD *, BOOL);
    HRESULT (WINAPI *SetModalInput)(void *, void *, DWORD, DWORD);
    HRESULT (WINAPI *ShowFloating)(void *, DWORD);
    HRESULT (WINAPI *GetShowFloatingStatus)(void *, DWORD *);
} TfLangBarMgrVtbl;
_Static_assert(sizeof(TfLangBarMgrVtbl) == 12 * sizeof(void *), "ITfLangBarMgr vtable size");

typedef struct {
    fn_TF_GetThreadFlags pTF_GetThreadFlags;
    fn_TF_CreateThreadMgr pTF_CreateThreadMgr;
    HANDLE ready_ev;
    HANDLE done_ev;
    DWORD worker_tid;
    DWORD f1;
    DWORD f2;
    DWORD f3;
    int ok;
} WORKER_CTX;

static DWORD WINAPI worker_thread_proc(LPVOID param) {
    WORKER_CTX *ctx = (WORKER_CTX *)param;
    ctx->worker_tid = GetCurrentThreadId();

    void *tm = NULL;
    if (ctx->pTF_CreateThreadMgr(&tm) != S_OK || tm == NULL) {
        SetEvent(ctx->ready_ev);
        return 1;
    }
    const TfThreadMgrExVtbl *vt = *(const TfThreadMgrExVtbl *const *)tm;
    DWORD cid = 0;
    if (vt->ActivateEx(tm, &cid, TF_TMAE_UIELEMENTENABLEDONLY | TF_TMF_IMMERSIVEMODE) != S_OK) {
        vt->Release(tm);
        SetEvent(ctx->ready_ev);
        return 2;
    }
    if (!ctx->pTF_GetThreadFlags(ctx->worker_tid, &ctx->f1, &ctx->f2, &ctx->f3)) {
        vt->Deactivate(tm);
        vt->Release(tm);
        SetEvent(ctx->ready_ev);
        return 3;
    }

    ctx->ok = 1;
    SetEvent(ctx->ready_ev);
    WaitForSingleObject(ctx->done_ev, INFINITE);

    if (vt->Deactivate(tm) != S_OK) {
        ctx->ok = 0;
    }
    vt->Release(tm);
    return ctx->ok ? 0 : 4;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE msctf = LoadLibraryW(L"msctf.dll");
    CHECK(k32 != NULL && msctf != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(msctf));

    GET(msctf, fn_TF_GetThreadFlags, TF_GetThreadFlags);
    GET(msctf, fn_TF_CreateThreadMgr, TF_CreateThreadMgr);
    GET(msctf, fn_TF_CreateLangBarMgr, TF_CreateLangBarMgr);

    /* All 7 withheld exports still resolve in msctf.dll as distinct thunks (not called). */
    const char *withheld_names[] = {
        "TF_CUASAppFix",
        "TF_CheckThreadInputIdle",
        "TF_ClearLangBarAddIns",
        "TF_DllDetachInOther",
        "TF_GetLangIcon",
        "TF_IsInMarshaling",
        "TF_RunInputCPL",
    };
    for (size_t i = 0; i < sizeof(withheld_names) / sizeof(withheld_names[0]); i++) {
        FARPROC fp = GetProcAddress(msctf, withheld_names[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pTF_GetThreadFlags);
    }

    DWORD tid = GetCurrentThreadId();
    DWORD pid = GetCurrentProcessId();
    CHECK(tid != 0u && pid != 0u);

    /* Save prior language-bar floating status and restore before exit. */
    void *lbm = NULL;
    CHECK(pTF_CreateLangBarMgr(&lbm) == S_OK && lbm != NULL);
    const TfLangBarMgrVtbl *lbm_vt = *(const TfLangBarMgrVtbl *const *)lbm;
    DWORD saved_floating = 0;
    CHECK(lbm_vt->GetShowFloatingStatus(lbm, &saved_floating) == S_OK);

    /* Positive: current thread query into unaligned slots with guard sentinels. */
    CHECK(lbm_vt->ShowFloating(lbm, TF_SFT_SHOWNORMAL) == S_OK);
    BYTE raw[20];
    memset(raw, 0xA5, sizeof(raw));
    LPDWORD u1 = (LPDWORD)(void *)(raw + 1);
    LPDWORD u2 = (LPDWORD)(void *)(raw + 6);
    LPDWORD u3 = (LPDWORD)(void *)(raw + 11);

    SetLastError(0x2468u);
    CHECK(pTF_GetThreadFlags(tid, u1, u2, u3) == TRUE);
    CHECK(GetLastError() == 0x2468u);
    CHECK(raw[0] == 0xA5 && raw[5] == 0xA5 && raw[10] == 0xA5 && raw[15] == 0xA5);

    DWORD f1 = 0, f2 = 0, f3 = 0;
    memcpy(&f1, u1, sizeof(f1));
    memcpy(&f2, u2, sizeof(f2));
    memcpy(&f3, u3, sizeof(f3));
    CHECK((f1 & TF_TFLAG_LANGBAR_HIDDEN) == 0u);
    CHECK(f2 == pid);

    /* Repeat call after Sleep(10) keeps the same TLS init tick; ShowFloating toggles bit 0x1. */
    Sleep(10);
    CHECK(lbm_vt->ShowFloating(lbm, TF_SFT_HIDDEN) == S_OK);
    DWORD f1_hid = 0, f2_rep = 0, f3_rep = 0;
    CHECK(pTF_GetThreadFlags(tid, &f1_hid, &f2_rep, &f3_rep) == TRUE);
    CHECK((f1_hid & TF_TFLAG_LANGBAR_HIDDEN) != 0u);
    CHECK(f2_rep == pid);
    CHECK(f3_rep == f3);

    /* ITfThreadMgrEx::ActivateEx / Deactivate transitions bits 0x10000000 and 0x00000004. */
    void *tm = NULL;
    CHECK(pTF_CreateThreadMgr(&tm) == S_OK && tm != NULL);
    const TfThreadMgrExVtbl *tm_vt = *(const TfThreadMgrExVtbl *const *)tm;

    DWORD cid1 = 0, cid2 = 0;
    CHECK(tm_vt->ActivateEx(tm, &cid1, TF_TMAE_UIELEMENTENABLEDONLY) == S_OK);
    DWORD f1_ui = 0;
    CHECK(pTF_GetThreadFlags(tid, &f1_ui, NULL, NULL) == TRUE);
    CHECK((f1_ui & TF_TFLAG_UIELEMENTENABLEDONLY) != 0u);
    CHECK((f1_ui & TF_TFLAG_IMMERSIVEMODE) == 0u);

    CHECK(tm_vt->ActivateEx(tm, &cid2, TF_TMF_IMMERSIVEMODE) == S_OK);
    DWORD f1_both = 0;
    CHECK(pTF_GetThreadFlags(tid, &f1_both, NULL, NULL) == TRUE);
    CHECK((f1_both & (TF_TFLAG_UIELEMENTENABLEDONLY | TF_TFLAG_IMMERSIVEMODE)) ==
          (TF_TFLAG_UIELEMENTENABLEDONLY | TF_TFLAG_IMMERSIVEMODE));

    CHECK(tm_vt->Deactivate(tm) == S_OK);
    CHECK(tm_vt->Deactivate(tm) == S_OK);
    DWORD f1_deact = 0;
    CHECK(pTF_GetThreadFlags(tid, &f1_deact, NULL, NULL) == TRUE);
    CHECK((f1_deact & (TF_TFLAG_UIELEMENTENABLEDONLY | TF_TFLAG_IMMERSIVEMODE)) == 0u);
    tm_vt->Release(tm);

    /* Independently nullable output subsets succeed on current thread. */
    CHECK(pTF_GetThreadFlags(tid, NULL, NULL, NULL) == TRUE);
    DWORD only_pid = 0, only_tick = 0;
    CHECK(pTF_GetThreadFlags(tid, NULL, &only_pid, NULL) == TRUE);
    CHECK(only_pid == pid);
    CHECK(pTF_GetThreadFlags(tid, NULL, NULL, &only_tick) == TRUE);
    CHECK(only_tick == f3);

    /* Negative: zero and unknown TIDs return FALSE and zero non-null unaligned outputs. */
    const DWORD bad_tids[] = { 0u, 0x7FFFFFFEu };
    for (size_t i = 0; i < sizeof(bad_tids) / sizeof(bad_tids[0]); i++) {
        DWORD v1 = 0xDEADBEEFu, v2 = 0xCAFEBABEu, v3 = 0x11223344u;
        memcpy(u1, &v1, sizeof(v1));
        memcpy(u2, &v2, sizeof(v2));
        memcpy(u3, &v3, sizeof(v3));
        SetLastError(0x369Cu);
        CHECK(pTF_GetThreadFlags(bad_tids[i], u1, u2, u3) == FALSE);
        CHECK(GetLastError() == 0x369Cu);
        memcpy(&v1, u1, sizeof(v1));
        memcpy(&v2, u2, sizeof(v2));
        memcpy(&v3, u3, sizeof(v3));
        CHECK(v1 == 0u && v2 == 0u && v3 == 0u);
        CHECK(raw[0] == 0xA5 && raw[5] == 0xA5 && raw[10] == 0xA5 && raw[15] == 0xA5);
    }

    /* Negative: bogus and read-only output pointers fail cleanly with zero partial writes. */
    LPDWORD bogus = (LPDWORD)(uintptr_t)0x1000u;
    DWORD keep = 0x55AA33CCu;
    CHECK(pTF_GetThreadFlags(tid, bogus, &keep, NULL) == FALSE && keep == 0x55AA33CCu);
    CHECK(pTF_GetThreadFlags(tid, &keep, bogus, NULL) == FALSE && keep == 0x55AA33CCu);
    CHECK(pTF_GetThreadFlags(tid, &keep, NULL, bogus) == FALSE && keep == 0x55AA33CCu);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot) != 0);
    LPDWORD ro = (LPDWORD)ro_page;
    CHECK(pTF_GetThreadFlags(tid, ro, &keep, NULL) == FALSE && keep == 0x55AA33CCu);
    CHECK(pTF_GetThreadFlags(tid, &keep, ro, NULL) == FALSE && keep == 0x55AA33CCu);
    CHECK(pTF_GetThreadFlags(tid, &keep, NULL, ro) == FALSE && keep == 0x55AA33CCu);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) != 0);

    /* Cross-thread query while worker is alive, and zeroing + FALSE after worker exits. */
    WORKER_CTX ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.pTF_GetThreadFlags = pTF_GetThreadFlags;
    ctx.pTF_CreateThreadMgr = pTF_CreateThreadMgr;
    ctx.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    ctx.done_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ctx.ready_ev != NULL && ctx.done_ev != NULL);

    HANDLE h_worker = CreateThread(NULL, 0, worker_thread_proc, &ctx, 0, NULL);
    CHECK(h_worker != NULL);
    CHECK(WaitForSingleObject(ctx.ready_ev, INFINITE) == WAIT_OBJECT_0);
    CHECK(ctx.ok == 1);
    CHECK(ctx.worker_tid != 0u && ctx.worker_tid != tid);

    DWORD cf1 = 0, cf2 = 0, cf3 = 0;
    CHECK(pTF_GetThreadFlags(ctx.worker_tid, &cf1, &cf2, &cf3) == TRUE);
    CHECK(cf1 == ctx.f1);
    CHECK((cf1 & (TF_TFLAG_UIELEMENTENABLEDONLY | TF_TFLAG_IMMERSIVEMODE)) ==
          (TF_TFLAG_UIELEMENTENABLEDONLY | TF_TFLAG_IMMERSIVEMODE));
    CHECK(cf2 == pid && cf2 == ctx.f2);
    CHECK(cf3 == ctx.f3);

    CHECK(SetEvent(ctx.done_ev) != 0);
    CHECK(WaitForSingleObject(h_worker, INFINITE) == WAIT_OBJECT_0);
    DWORD exit_code = 99u;
    CHECK(GetExitCodeThread(h_worker, &exit_code) != 0 && exit_code == 0u);
    CHECK(CloseHandle(h_worker) != 0);
    CHECK(CloseHandle(ctx.ready_ev) != 0);
    CHECK(CloseHandle(ctx.done_ev) != 0);

    cf1 = 0xCAFEBABEu;
    cf2 = 0xDEADBEEFu;
    cf3 = 0x13572468u;
    CHECK(pTF_GetThreadFlags(ctx.worker_tid, &cf1, &cf2, &cf3) == FALSE);
    CHECK(cf1 == 0u && cf2 == 0u && cf3 == 0u);

    /* Restore original language-bar floating status. */
    CHECK(lbm_vt->ShowFloating(lbm, saved_floating) == S_OK);
    lbm_vt->Release(lbm);

    CHECK(FreeLibrary(msctf) != 0);
    puts("PASS zero_msctf_retail");
    return 0;
}
