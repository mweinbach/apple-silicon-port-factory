/* Dynamic Win64 guest test for wer.dll!WerpSetCallBack and its guest-local
 * WerReportSubmit / application-recovery consumers.
 *
 * Verified retail AMD64 PE/PDB evidence:
 * - Win7 RTM (6.1.7600.16385, MSDL 4A5BE0817c000, wer.pdb 73B967D92AC143868AFF9F21BDFA12A22) #87 RVA 0x3395c
 * - Win8 RTM (6.2.9200.16384, MSDL 501081CC6e000, wer.pdb 78387D764F934E009F06708FEB413F182) #95 RVA 0xbdc4
 * - Win8.1 (6.3.9600.17415, MSDL 54503B1284000, wer.pdb 7EF9FEE536B241539C3DB3634F07E4A92) #120 RVA 0x2c730
 * - Win10 (10.0.10240.18519, MSDL 5E5F690Ca0000, Wer.pdb B8489DB7F9B646C894B809DC3161F32B1) #126 RVA 0x8880
 * - Win11 (10.0.26100.712, MSDL 4389CF4Aec000, Wer.pdb 3AC55CE2441D7EDF58D0DC5BB29D06881) #115 RVA 0x560f0
 *
 * Also checks WerpRestartApplication and WerpIsTransportAvailable remain
 * exported stubs (withheld: process launch/termination and breaking Win7 vs
 * Win8+ ABI + network transport dependency).
 */
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define BIND(mod, type, name)                                        \
    type p_##name = (type)(void *)GetProcAddress((mod), #name);      \
    CHECK(p_##name != NULL)

#define G_HR_OK                  ((HRESULT)0x00000000L)
#define G_HR_INVALIDARG          ((HRESULT)0x80070057L)
#define G_WER_S_DISABLED         ((HRESULT)0x001B0003L)
#define G_WER_E_CANCELLED        ((HRESULT)0x801B8001L)

#define G_WER_REP_NON_CRITICAL   0u
#define G_WER_REP_APP_CRASH      2u
#define G_WER_CONSENT_APPROVED   2u
#define G_WER_CONSENT_DENIED     3u
#define G_WER_SUBMIT_HONOR_REC   0x00000001u
#define G_WER_RES_DISABLED       5u
#define G_WER_RES_CANCELLED      6u

#define G_WER_CB_DOC_RECOVERY    4u
#define G_WER_CB_FINAL           7u

typedef struct {
    HANDLE  hReport;
    DWORD   dwEventType;
    DWORD   _pad0;
    HANDLE  hCancelEvent;
    HRESULT hrStatus;
    DWORD   dwElapsedMs;
    BYTE    reserved[0x50];
} G_WER_CALLBACK_DATA;

_Static_assert(sizeof(G_WER_CALLBACK_DATA) == 0x70, "WER_CALLBACK_DATA size");
_Static_assert(offsetof(G_WER_CALLBACK_DATA, hReport) == 0x00, "hReport offset");
_Static_assert(offsetof(G_WER_CALLBACK_DATA, dwEventType) == 0x08, "dwEventType offset");
_Static_assert(offsetof(G_WER_CALLBACK_DATA, hCancelEvent) == 0x10, "hCancelEvent offset");
_Static_assert(offsetof(G_WER_CALLBACK_DATA, hrStatus) == 0x18, "hrStatus offset");
_Static_assert(offsetof(G_WER_CALLBACK_DATA, dwElapsedMs) == 0x1C, "dwElapsedMs offset");
_Static_assert(offsetof(G_WER_CALLBACK_DATA, reserved) == 0x20, "reserved offset");

typedef HRESULT (WINAPI *fn_WerReportCreate)(LPCWSTR, DWORD, const void *, HANDLE *);
typedef HRESULT (WINAPI *fn_WerReportSubmit)(HANDLE, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_WerReportCloseHandle)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpSetCallBack)(HANDLE, void *, void *);
typedef HRESULT (WINAPI *fn_WerpReportCancel)(HANDLE);

typedef HRESULT (WINAPI *fn_RegisterApplicationRecoveryCallback)(void *, void *, DWORD, DWORD);
typedef HRESULT (WINAPI *fn_ApplicationRecoveryInProgress)(BOOL *);
typedef void    (WINAPI *fn_ApplicationRecoveryFinished)(BOOL);

static fn_WerReportSubmit       g_WerReportSubmit;
static fn_WerReportCloseHandle  g_WerReportCloseHandle;
static fn_WerpSetCallBack       g_WerpSetCallBack;
static fn_WerpReportCancel      g_WerpReportCancel;
static fn_ApplicationRecoveryInProgress g_ApplicationRecoveryInProgress;
static fn_ApplicationRecoveryFinished   g_ApplicationRecoveryFinished;

static DWORD g_seq = 0;
static DWORD g_app_rec_calls = 0;
static DWORD g_app_rec_ping_ok = 0;
static DWORD g_app_rec_order = 0;

typedef struct {
    HANDLE  expected_handle;
    BOOL    doc_return;
    DWORD   action; /* 0=none, 1=clear, 2=replace, 3=close, 4=nested, 5=cancel */
    void   *alt_cb;
    void   *alt_ctx;
    DWORD   count;
    DWORD   events[8];
    HRESULT statuses[8];
    DWORD   orders[8];
    BOOL    reserved_all_zero;
    BOOL    handle_matched;
    BOOL    cancel_null;
} G_TRACE_CTX;

static DWORD WINAPI app_recovery_cb(void *param) {
    (void)param;
    g_app_rec_order = ++g_seq;
    g_app_rec_calls++;
    BOOL cancelled = 77;
    if (g_ApplicationRecoveryInProgress(&cancelled) == G_HR_OK && cancelled == FALSE) {
        g_app_rec_ping_ok++;
    }
    g_ApplicationRecoveryFinished(TRUE);
    return 0;
}

static BOOL WINAPI wer_trace_cb(void *pvContext, G_WER_CALLBACK_DATA *pData) {
    G_TRACE_CTX *ctx = (G_TRACE_CTX *)pvContext;
    if (!ctx || !pData) {
        return FALSE;
    }
    if (pData->hReport != ctx->expected_handle) {
        ctx->handle_matched = FALSE;
    }
    if (pData->hCancelEvent != NULL) {
        ctx->cancel_null = FALSE;
    }
    for (size_t i = 0; i < sizeof(pData->reserved); i++) {
        if (pData->reserved[i] != 0) {
            ctx->reserved_all_zero = FALSE;
        }
    }
    if (ctx->count < 8) {
        ctx->events[ctx->count] = pData->dwEventType;
        ctx->statuses[ctx->count] = pData->hrStatus;
        ctx->orders[ctx->count] = ++g_seq;
        ctx->count++;
    }
    if (pData->dwEventType == G_WER_CB_DOC_RECOVERY) {
        if (ctx->action == 1) {
            (void)g_WerpSetCallBack(pData->hReport, NULL, NULL);
        } else if (ctx->action == 2) {
            (void)g_WerpSetCallBack(pData->hReport, ctx->alt_cb, ctx->alt_ctx);
        } else if (ctx->action == 3) {
            (void)g_WerReportCloseHandle(pData->hReport);
        } else if (ctx->action == 4) {
            DWORD nested_res = 0;
            (void)g_WerReportSubmit(
                pData->hReport, G_WER_CONSENT_APPROVED, G_WER_SUBMIT_HONOR_REC, &nested_res);
        } else if (ctx->action == 5) {
            (void)g_WerpReportCancel(pData->hReport);
        }
        return ctx->doc_return;
    }
    return FALSE;
}

static BOOL WINAPI wer_alt_cb(void *pvContext, G_WER_CALLBACK_DATA *pData) {
    G_TRACE_CTX *ctx = (G_TRACE_CTX *)pvContext;
    if (!ctx || !pData) {
        return FALSE;
    }
    if (pData->hReport != ctx->expected_handle) {
        ctx->handle_matched = FALSE;
    }
    if (ctx->count < 8) {
        ctx->events[ctx->count] = pData->dwEventType;
        ctx->statuses[ctx->count] = pData->hrStatus;
        ctx->orders[ctx->count] = ++g_seq;
        ctx->count++;
    }
    return FALSE;
}

static void init_ctx(G_TRACE_CTX *ctx, HANDLE h, BOOL doc_return, DWORD action) {
    memset(ctx, 0, sizeof(*ctx));
    ctx->expected_handle = h;
    ctx->doc_return = doc_return;
    ctx->action = action;
    ctx->reserved_all_zero = TRUE;
    ctx->handle_matched = TRUE;
    ctx->cancel_null = TRUE;
}

int main(void) {
    HMODULE wer = LoadLibraryW(L"wer.dll");
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    CHECK(wer != NULL && k32 != NULL);

    BIND(wer, fn_WerReportCreate, WerReportCreate);
    BIND(wer, fn_WerReportSubmit, WerReportSubmit);
    BIND(wer, fn_WerReportCloseHandle, WerReportCloseHandle);
    BIND(wer, fn_WerpSetCallBack, WerpSetCallBack);
    BIND(wer, fn_WerpReportCancel, WerpReportCancel);
    BIND(k32, fn_RegisterApplicationRecoveryCallback, RegisterApplicationRecoveryCallback);
    BIND(k32, fn_ApplicationRecoveryInProgress, ApplicationRecoveryInProgress);
    BIND(k32, fn_ApplicationRecoveryFinished, ApplicationRecoveryFinished);

    /* Withheld exports stay present as stubs in wer.dll export table. */
    CHECK(GetProcAddress(wer, "WerpRestartApplication") != NULL);
    CHECK(GetProcAddress(wer, "WerpIsTransportAvailable") != NULL);

    g_WerReportSubmit = p_WerReportSubmit;
    g_WerReportCloseHandle = p_WerReportCloseHandle;
    g_WerpSetCallBack = p_WerpSetCallBack;
    g_WerpReportCancel = p_WerpReportCancel;
    g_ApplicationRecoveryInProgress = p_ApplicationRecoveryInProgress;
    g_ApplicationRecoveryFinished = p_ApplicationRecoveryFinished;

    /* 1. Invalid handles and non-executable callback pointers rejected. */
    CHECK(p_WerpSetCallBack(NULL, (void *)wer_trace_cb, NULL) == G_HR_INVALIDARG);
    CHECK(p_WerpSetCallBack((HANDLE)(uintptr_t)0xDEADBEEFu, (void *)wer_trace_cb, NULL) == G_HR_INVALIDARG);

    HANDLE h = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH_R466", G_WER_REP_APP_CRASH, NULL, &h) == G_HR_OK);
    CHECK(h != NULL);

    BYTE *rw_page = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(rw_page != NULL);
    rw_page[0] = 0xC3;
    CHECK(p_WerpSetCallBack(h, rw_page, NULL) == G_HR_INVALIDARG);
    CHECK(VirtualFree(rw_page, 0, MEM_RELEASE));

    CHECK(p_WerpSetCallBack(h, (void *)wer_trace_cb, (void *)(uintptr_t)0x1234u) == G_HR_OK);
    CHECK(p_WerpSetCallBack(h, NULL, NULL) == G_HR_OK);
    CHECK(p_WerReportCloseHandle(h) == G_HR_OK);
    CHECK(p_WerpSetCallBack(h, (void *)wer_trace_cb, NULL) == G_HR_INVALIDARG);

    /* Register genuine local application recovery callback. */
    CHECK(p_RegisterApplicationRecoveryCallback((void *)app_recovery_cb, NULL, 5000, 0) == G_HR_OK);

    /* 2. Event 4 returns TRUE -> skips default app recovery, then Event 7 fires. */
    HANDLE h1 = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH_R466_1", G_WER_REP_APP_CRASH, NULL, &h1) == G_HR_OK);
    G_TRACE_CTX ctx1;
    init_ctx(&ctx1, h1, TRUE, 0);
    DWORD rec_before = g_app_rec_calls;
    CHECK(p_WerpSetCallBack(h1, (void *)wer_trace_cb, &ctx1) == G_HR_OK);
    DWORD submit_res = 0;
    CHECK(p_WerReportSubmit(h1, G_WER_CONSENT_APPROVED, G_WER_SUBMIT_HONOR_REC, &submit_res) == G_HR_OK);
    CHECK(submit_res == G_WER_RES_DISABLED);
    CHECK(g_app_rec_calls == rec_before);
    CHECK(ctx1.handle_matched && ctx1.cancel_null && ctx1.reserved_all_zero);
    CHECK(ctx1.count == 2);
    CHECK(ctx1.events[0] == G_WER_CB_DOC_RECOVERY && ctx1.statuses[0] == G_HR_OK);
    CHECK(ctx1.events[1] == G_WER_CB_FINAL && ctx1.statuses[1] == G_WER_S_DISABLED);
    CHECK(ctx1.orders[0] < ctx1.orders[1]);
    CHECK(p_WerReportCloseHandle(h1) == G_HR_OK);

    /* 3. Event 4 returns FALSE -> falls through to app recovery, then Event 7 fires. */
    HANDLE h2 = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH_R466_2", G_WER_REP_APP_CRASH, NULL, &h2) == G_HR_OK);
    G_TRACE_CTX ctx2;
    init_ctx(&ctx2, h2, FALSE, 0);
    g_seq = 0;
    g_app_rec_order = 0;
    DWORD rec_before2 = g_app_rec_calls;
    DWORD ping_before2 = g_app_rec_ping_ok;
    CHECK(p_WerpSetCallBack(h2, (void *)wer_trace_cb, &ctx2) == G_HR_OK);
    submit_res = 0;
    CHECK(p_WerReportSubmit(h2, G_WER_CONSENT_APPROVED, G_WER_SUBMIT_HONOR_REC, &submit_res) == G_HR_OK);
    CHECK(submit_res == G_WER_RES_DISABLED);
    CHECK(g_app_rec_calls == rec_before2 + 1);
    CHECK(g_app_rec_ping_ok == ping_before2 + 1);
    CHECK(ctx2.count == 2);
    CHECK(ctx2.events[0] == G_WER_CB_DOC_RECOVERY && ctx2.events[1] == G_WER_CB_FINAL);
    CHECK(ctx2.statuses[1] == G_WER_S_DISABLED);
    CHECK(ctx2.orders[0] == 1 && g_app_rec_order == 2 && ctx2.orders[1] == 3);

    /* 4. Clearing callback suppresses Event 4 & Event 7; app recovery still runs. */
    init_ctx(&ctx2, h2, FALSE, 0);
    DWORD rec_before4 = g_app_rec_calls;
    CHECK(p_WerpSetCallBack(h2, NULL, NULL) == G_HR_OK);
    CHECK(p_WerReportSubmit(h2, G_WER_CONSENT_APPROVED, G_WER_SUBMIT_HONOR_REC, &submit_res) == G_HR_OK);
    CHECK(ctx2.count == 0);
    CHECK(g_app_rec_calls == rec_before4 + 1);
    CHECK(p_WerReportCloseHandle(h2) == G_HR_OK);

    /* 5. Non-critical report skips Event 4, fires Event 7 with WER_S_DISABLED. */
    HANDLE h_nc = NULL;
    CHECK(p_WerReportCreate(L"NONCRIT_R466", G_WER_REP_NON_CRITICAL, NULL, &h_nc) == G_HR_OK);
    G_TRACE_CTX ctx_nc;
    init_ctx(&ctx_nc, h_nc, TRUE, 0);
    CHECK(p_WerpSetCallBack(h_nc, (void *)wer_trace_cb, &ctx_nc) == G_HR_OK);
    CHECK(p_WerReportSubmit(h_nc, G_WER_CONSENT_APPROVED, G_WER_SUBMIT_HONOR_REC, &submit_res) == G_HR_OK);
    CHECK(submit_res == G_WER_RES_DISABLED);
    CHECK(ctx_nc.count == 1 && ctx_nc.events[0] == G_WER_CB_FINAL && ctx_nc.statuses[0] == G_WER_S_DISABLED);
    CHECK(p_WerReportCloseHandle(h_nc) == G_HR_OK);

    /* 6. Consent denied skips Event 4/recovery, fires Event 7 with WER_E_CANCELLED. */
    HANDLE h_den = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH_R466_DEN", G_WER_REP_APP_CRASH, NULL, &h_den) == G_HR_OK);
    G_TRACE_CTX ctx_den;
    init_ctx(&ctx_den, h_den, TRUE, 0);
    DWORD rec_before6 = g_app_rec_calls;
    CHECK(p_WerpSetCallBack(h_den, (void *)wer_trace_cb, &ctx_den) == G_HR_OK);
    CHECK(p_WerReportSubmit(h_den, G_WER_CONSENT_DENIED, G_WER_SUBMIT_HONOR_REC, &submit_res) == G_HR_OK);
    CHECK(submit_res == G_WER_RES_CANCELLED);
    CHECK(g_app_rec_calls == rec_before6);
    CHECK(ctx_den.count == 1 && ctx_den.events[0] == G_WER_CB_FINAL && ctx_den.statuses[0] == G_WER_E_CANCELLED);

    /* 7. Pre-cancelled via WerpReportCancel skips both Event 4 and Event 7. */
    init_ctx(&ctx_den, h_den, TRUE, 0);
    CHECK(p_WerpReportCancel(h_den) == G_HR_OK);
    CHECK(p_WerReportSubmit(h_den, G_WER_CONSENT_APPROVED, G_WER_SUBMIT_HONOR_REC, &submit_res) == G_HR_OK);
    CHECK(submit_res == G_WER_RES_CANCELLED);
    CHECK(ctx_den.count == 0);
    CHECK(p_WerReportCloseHandle(h_den) == G_HR_OK);

    /* 8. Re-entrant replacement inside Event 4 routes Event 7 to replacement. */
    HANDLE h_rep = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH_R466_REP", G_WER_REP_APP_CRASH, NULL, &h_rep) == G_HR_OK);
    G_TRACE_CTX ctx_rep, ctx_alt;
    init_ctx(&ctx_rep, h_rep, TRUE, 2);
    init_ctx(&ctx_alt, h_rep, FALSE, 0);
    ctx_rep.alt_cb = (void *)wer_alt_cb;
    ctx_rep.alt_ctx = &ctx_alt;
    CHECK(p_WerpSetCallBack(h_rep, (void *)wer_trace_cb, &ctx_rep) == G_HR_OK);
    CHECK(p_WerReportSubmit(h_rep, G_WER_CONSENT_APPROVED, G_WER_SUBMIT_HONOR_REC, &submit_res) == G_HR_OK);
    CHECK(ctx_rep.count == 1 && ctx_rep.events[0] == G_WER_CB_DOC_RECOVERY);
    CHECK(ctx_alt.count == 1 && ctx_alt.events[0] == G_WER_CB_FINAL && ctx_alt.statuses[0] == G_WER_S_DISABLED);
    CHECK(p_WerReportCloseHandle(h_rep) == G_HR_OK);

    /* 9. Re-entrant clear inside Event 4 suppresses Event 7. */
    HANDLE h_clr = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH_R466_CLR", G_WER_REP_APP_CRASH, NULL, &h_clr) == G_HR_OK);
    G_TRACE_CTX ctx_clr;
    init_ctx(&ctx_clr, h_clr, TRUE, 1);
    CHECK(p_WerpSetCallBack(h_clr, (void *)wer_trace_cb, &ctx_clr) == G_HR_OK);
    CHECK(p_WerReportSubmit(h_clr, G_WER_CONSENT_APPROVED, G_WER_SUBMIT_HONOR_REC, &submit_res) == G_HR_OK);
    CHECK(ctx_clr.count == 1 && ctx_clr.events[0] == G_WER_CB_DOC_RECOVERY);
    CHECK(p_WerReportCloseHandle(h_clr) == G_HR_OK);

    /* 10. Re-entrant close inside Event 4 safely suppresses Event 7. */
    HANDLE h_cls = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH_R466_CLS", G_WER_REP_APP_CRASH, NULL, &h_cls) == G_HR_OK);
    G_TRACE_CTX ctx_cls;
    init_ctx(&ctx_cls, h_cls, TRUE, 3);
    CHECK(p_WerpSetCallBack(h_cls, (void *)wer_trace_cb, &ctx_cls) == G_HR_OK);
    CHECK(p_WerReportSubmit(h_cls, G_WER_CONSENT_APPROVED, G_WER_SUBMIT_HONOR_REC, &submit_res) == G_HR_OK);
    CHECK(ctx_cls.count == 1 && ctx_cls.events[0] == G_WER_CB_DOC_RECOVERY);

    /* 11. Re-entrant WerpReportCancel inside Event 4 delivers WER_E_CANCELLED to Event 7. */
    HANDLE h_can = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH_R466_CAN", G_WER_REP_APP_CRASH, NULL, &h_can) == G_HR_OK);
    G_TRACE_CTX ctx_can;
    init_ctx(&ctx_can, h_can, TRUE, 5);
    CHECK(p_WerpSetCallBack(h_can, (void *)wer_trace_cb, &ctx_can) == G_HR_OK);
    CHECK(p_WerReportSubmit(h_can, G_WER_CONSENT_APPROVED, G_WER_SUBMIT_HONOR_REC, &submit_res) == G_HR_OK);
    CHECK(ctx_can.count == 2 && ctx_can.events[0] == G_WER_CB_DOC_RECOVERY);
    CHECK(ctx_can.events[1] == G_WER_CB_FINAL && ctx_can.statuses[1] == G_WER_E_CANCELLED);
    CHECK(p_WerReportCloseHandle(h_can) == G_HR_OK);

    /* 12. Nested WerReportSubmit on same handle inside Event 4 does not recurse. */
    HANDLE h_nest = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH_R466_NEST", G_WER_REP_APP_CRASH, NULL, &h_nest) == G_HR_OK);
    G_TRACE_CTX ctx_nest;
    init_ctx(&ctx_nest, h_nest, TRUE, 4);
    CHECK(p_WerpSetCallBack(h_nest, (void *)wer_trace_cb, &ctx_nest) == G_HR_OK);
    CHECK(p_WerReportSubmit(h_nest, G_WER_CONSENT_APPROVED, G_WER_SUBMIT_HONOR_REC, &submit_res) == G_HR_OK);
    CHECK(ctx_nest.count == 2 && ctx_nest.events[0] == G_WER_CB_DOC_RECOVERY && ctx_nest.events[1] == G_WER_CB_FINAL);
    CHECK(p_WerReportCloseHandle(h_nest) == G_HR_OK);

    /* 13. Executable page demoted to RW before submit is safely skipped at dispatch. */
    BYTE *page = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(page, 4096, PAGE_EXECUTE_READ, &old_prot));
    HANDLE h_dem = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH_R466_DEM", G_WER_REP_APP_CRASH, NULL, &h_dem) == G_HR_OK);
    CHECK(p_WerpSetCallBack(h_dem, page, NULL) == G_HR_OK);
    CHECK(VirtualProtect(page, 4096, PAGE_READWRITE, &old_prot));
    DWORD rec_before13 = g_app_rec_calls;
    CHECK(p_WerReportSubmit(h_dem, G_WER_CONSENT_APPROVED, G_WER_SUBMIT_HONOR_REC, &submit_res) == G_HR_OK);
    CHECK(submit_res == G_WER_RES_DISABLED);
    CHECK(g_app_rec_calls == rec_before13 + 1);
    CHECK(VirtualFree(page, 0, MEM_RELEASE));
    /* A different executable reservation at the old address is not the callback. */
    CHECK(VirtualAlloc(page, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ) == page);
    CHECK(p_WerReportSubmit(h_dem, G_WER_CONSENT_APPROVED, G_WER_SUBMIT_HONOR_REC, &submit_res) == G_HR_OK);
    CHECK(g_app_rec_calls == rec_before13 + 2);
    CHECK(p_WerReportCloseHandle(h_dem) == G_HR_OK);
    CHECK(VirtualFree(page, 0, MEM_RELEASE));

    puts("PASS zero_recovery466");
    return 0;
}
