// Dynamic Win64 guest test for Win10 10240.18519 wer.dll!WerpSubmitReportFromStore.
// Verifies validation, SysprepLock-disabled local submission, callback event 7
// (+0x18 raw 0x1b0003) with masked flags 0x100, reentrant and repeat duplicate
// rejection (0x8007139f, WerReportFailed=4), store/archive immutability,
// pre-cancel via WerpReportCancel (S_OK, WerReportCancelled=6, no event), and
// cross-thread Global\<ReportIdentifier> mutex contention and release.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define BIND(mod, type, name)                                     \
    type p_##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p_##name != NULL)

#define G_HR_OK                ((HRESULT)0x00000000L)
#define G_HR_NOTIMPL           ((HRESULT)0x80004001L)
#define G_HR_INVALIDARG        ((HRESULT)0x80070057L)
#define G_HR_INVALID_STATE     ((HRESULT)0x8007139FL)
#define G_WER_S_DISABLED_RAW   0x001B0003u

#define G_WER_RES_FAILED       4u
#define G_WER_RES_DISABLED     5u
#define G_WER_RES_CANCELLED    6u
#define G_WER_CB_FINAL         7u

#define G_WAIT_MS              5000u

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

typedef HRESULT (WINAPI *fn_WerpOpenMachineQueue)(HANDLE *);
typedef void    (WINAPI *fn_WerpCloseStore)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpLoadReport)(HANDLE, LPCWSTR, HANDLE *, DWORD, BOOL);
typedef HRESULT (WINAPI *fn_WerpSetReportFlags)(HANDLE, DWORD);
typedef HRESULT (WINAPI *fn_WerpGetReportFlags)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpSetCallBack)(HANDLE, void *, void *);
typedef HRESULT (WINAPI *fn_WerpReportCancel)(HANDLE);
typedef HRESULT (WINAPI *fn_WerReportCloseHandle)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpSubmitReportFromStore)(
    HANDLE, LPCWSTR, HANDLE, void *, HANDLE *, DWORD, DWORD *);

static fn_WerpGetReportFlags        g_WerpGetReportFlags;
static fn_WerpSubmitReportFromStore g_WerpSubmitReportFromStore;

static const WCHAR kReportKey[] = L"CrashTest627";
static const WCHAR kReportMutex[] = L"Global\\12345678-1234-1234-1234-123456789abc";
static const WCHAR kSysprepLock[] =
    L"Software\\Microsoft\\Windows\\Windows Error Reporting\\SysprepLock";
static const WCHAR kReportWer[] =
    L"Version=1\r\n"
    L"EventType=LocalTest\r\n"
    L"ReportType=1\r\n"
    L"Consent=3\r\n"
    L"ReportIdentifier=12345678-1234-1234-1234-123456789abc\r\n"
    L"ReportFlags=256\r\n"
    L"EventTime=133500000000000000\r\n";

typedef struct {
    HANDLE  store;
    LPCWSTR key;
    HANDLE  expected_handle;
    BOOL    do_reentrant;
    DWORD   count;
    DWORD   events[4];
    DWORD   raw_status[4];
    BOOL    handle_matched;
    BOOL    cancel_null;
    BOOL    reserved_all_zero;
    HRESULT flags_hr;
    DWORD   flags_seen;
    HRESULT reentrant_hr;
    DWORD   reentrant_res;
    DWORD  *retire_result;
    BOOL    replaced;
} G_CB_CTX;

typedef struct {
    HANDLE ev_held;
    HANDLE ev_release;
    LONG   held_ok;
    LONG   released_ok;
} G_MUTEX_CTX;

static void init_cb_ctx(G_CB_CTX *ctx, HANDLE store, LPCWSTR key, HANDLE h, BOOL reentrant) {
    memset(ctx, 0, sizeof(*ctx));
    ctx->store = store;
    ctx->key = key;
    ctx->expected_handle = h;
    ctx->do_reentrant = reentrant;
    ctx->handle_matched = TRUE;
    ctx->cancel_null = TRUE;
    ctx->reserved_all_zero = TRUE;
    ctx->flags_hr = E_FAIL;
    ctx->flags_seen = 0xFFFFFFFFu;
    ctx->reentrant_hr = E_FAIL;
    ctx->reentrant_res = 0xFFFFFFFFu;
}

static BOOL WINAPI submit_cb(void *pvContext, G_WER_CALLBACK_DATA *pData) {
    G_CB_CTX *ctx = (G_CB_CTX *)pvContext;
    if (!ctx || !pData) {
        return FALSE;
    }
    if (pData->hReport != ctx->expected_handle) {
        ctx->handle_matched = FALSE;
    }
    if (pData->hCancelEvent != NULL) {
        ctx->cancel_null = FALSE;
    }
    for (size_t i = 0; i < sizeof(pData->reserved); ++i) {
        if (pData->reserved[i] != 0) {
            ctx->reserved_all_zero = FALSE;
        }
    }

    DWORD raw_status = 0;
    memcpy(&raw_status, (const BYTE *)pData + 0x18, sizeof(raw_status));

    if (ctx->count < 4) {
        ctx->events[ctx->count] = pData->dwEventType;
        ctx->raw_status[ctx->count] = raw_status;
    }
    ctx->count++;

    if (ctx->count == 1) {
        if (ctx->retire_result && *ctx->retire_result == 0xdeadbeef &&
            VirtualFree(ctx->retire_result, 0, MEM_RELEASE)) {
            DWORD *p = VirtualAlloc(ctx->retire_result, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            if (p == ctx->retire_result) {
                *p = 0xabcdef12;
                ctx->replaced = TRUE;
            }
        }
        DWORD fl = 0xFFFFFFFFu;
        ctx->flags_hr = g_WerpGetReportFlags(pData->hReport, &fl);
        ctx->flags_seen = fl;
        if (ctx->do_reentrant) {
            DWORD rres = 0xDEADBEEFu;
            ctx->reentrant_hr = g_WerpSubmitReportFromStore(
                ctx->store, ctx->key, pData->hReport, NULL, NULL, 0, &rres);
            ctx->reentrant_res = rres;
        }
    }
    return FALSE;
}

static DWORD WINAPI mutex_holder_proc(LPVOID param) {
    G_MUTEX_CTX *ctx = (G_MUTEX_CTX *)param;
    SetLastError(0);
    HANDLE h_mtx = CreateMutexW(NULL, TRUE, kReportMutex);
    DWORD err = GetLastError();
    if (h_mtx != NULL && err != ERROR_ALREADY_EXISTS) {
        ctx->held_ok = 1;
    }
    (void)SetEvent(ctx->ev_held);
    DWORD w = WaitForSingleObject(ctx->ev_release, G_WAIT_MS);
    if (h_mtx != NULL) {
        BOOL rel = ReleaseMutex(h_mtx);
        BOOL cls = CloseHandle(h_mtx);
        if (w == WAIT_OBJECT_0 && rel && cls) {
            ctx->released_ok = 1;
        }
    }
    return 0;
}

static int join_path(WCHAR *dst, size_t cap, LPCWSTR a, LPCWSTR b) {
    size_t la = wcslen(a);
    size_t lb = wcslen(b);
    while (la > 0 && (a[la - 1] == L'\\' || a[la - 1] == L'/')) {
        la--;
    }
    if (la + 1 + lb + 1 > cap) {
        return 0;
    }
    wmemcpy(dst, a, la);
    dst[la] = L'\\';
    wmemcpy(dst + la + 1, b, lb + 1);
    return 1;
}
#define join2(dst, cap, a, b) CHECK(join_path((dst), (cap), (a), (b)))

static int ensure_dir(LPCWSTR path) {
    return CreateDirectoryW(path, NULL) || GetLastError() == ERROR_ALREADY_EXISTS;
}

static int eq_wide_ci(LPCWSTR a, LPCWSTR b) {
    while (*a && *b) {
        WCHAR ca = *a++;
        WCHAR cb = *b++;
        if (ca >= L'A' && ca <= L'Z') ca = (WCHAR)(ca - L'A' + L'a');
        if (cb >= L'A' && cb <= L'Z') cb = (WCHAR)(cb - L'A' + L'a');
        if (ca != cb) return 0;
    }
    return *a == 0 && *b == 0;
}

static int write_utf16le_bom(LPCWSTR path, const WCHAR *text) {
    HANDLE fh = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                            FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) return 0;
    uint16_t bom = 0xFEFFu;
    DWORD written = 0;
    BOOL ok = WriteFile(fh, &bom, 2, &written, NULL) && written == 2;
    if (ok) {
        DWORD bytes = (DWORD)(wcslen(text) * sizeof(WCHAR));
        ok = WriteFile(fh, text, bytes, &written, NULL) && written == bytes;
    }
    if (!CloseHandle(fh)) ok = FALSE;
    return ok ? 1 : 0;
}

static int verify_utf16le_bom(LPCWSTR path, const WCHAR *expected) {
    HANDLE fh = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL,
                            OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) return 0;
    DWORD text_bytes = (DWORD)(wcslen(expected) * sizeof(WCHAR));
    DWORD want_bytes = 2u + text_bytes;
    LARGE_INTEGER fsz;
    BYTE buf[1024];
    DWORD got = 0;
    int ok = 0;
    if (want_bytes <= sizeof(buf) && GetFileSizeEx(fh, &fsz) &&
        fsz.QuadPart == (LONGLONG)want_bytes &&
        ReadFile(fh, buf, want_bytes, &got, NULL) && got == want_bytes &&
        buf[0] == 0xFFu && buf[1] == 0xFEu &&
        memcmp(buf + 2, expected, text_bytes) == 0) {
        ok = 1;
    }
    if (!CloseHandle(fh)) ok = 0;
    return ok;
}

static int verify_dir_entries(LPCWSTR dir, LPCWSTR expected_single) {
    WCHAR pat[MAX_PATH];
    if (!join_path(pat, MAX_PATH, dir, L"*")) return 0;
    WIN32_FIND_DATAW fd;
    HANDLE hf = FindFirstFileW(pat, &fd);
    if (hf == INVALID_HANDLE_VALUE) {
        return (expected_single == NULL && GetLastError() == ERROR_FILE_NOT_FOUND) ? 1 : 0;
    }
    int count = 0;
    int matched = 0;
    do {
        if (wcscmp(fd.cFileName, L".") == 0 || wcscmp(fd.cFileName, L"..") == 0) {
            continue;
        }
        count++;
        if (expected_single != NULL && eq_wide_ci(fd.cFileName, expected_single)) {
            matched = 1;
        }
    } while (FindNextFileW(hf, &fd));
    DWORD end_err = GetLastError();
    FindClose(hf);
    if (end_err != ERROR_NO_MORE_FILES) return 0;
    if (expected_single == NULL) return count == 0;
    return count == 1 && matched == 1;
}

int main(void) {
    const HRESULT hr_already_exists = HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS);

    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE adv = GetModuleHandleW(L"advapi32.dll");
    HMODULE wer = LoadLibraryW(L"wer.dll");
    CHECK(k32 != NULL && adv != NULL && wer != NULL);
    /* Guard guest-only registry and environment mutations before touching HKLM. */
    CHECK(is_port_builtin(k32) && is_port_builtin(adv) && is_port_builtin(wer));

    BIND(wer, fn_WerpOpenMachineQueue, WerpOpenMachineQueue);
    BIND(wer, fn_WerpCloseStore, WerpCloseStore);
    BIND(wer, fn_WerpLoadReport, WerpLoadReport);
    BIND(wer, fn_WerpSetReportFlags, WerpSetReportFlags);
    BIND(wer, fn_WerpGetReportFlags, WerpGetReportFlags);
    BIND(wer, fn_WerpGetReportFlags, WerpGetReportFinalConsent);
    BIND(wer, fn_WerpSetCallBack, WerpSetCallBack);
    BIND(wer, fn_WerpReportCancel, WerpReportCancel);
    BIND(wer, fn_WerReportCloseHandle, WerReportCloseHandle);
    BIND(wer, fn_WerpSubmitReportFromStore, WerpSubmitReportFromStore);

    g_WerpGetReportFlags = p_WerpGetReportFlags;
    g_WerpSubmitReportFromStore = p_WerpSubmitReportFromStore;

    WCHAR saved_allusers[MAX_PATH];
    DWORD saved_au_len = GetEnvironmentVariableW(L"ALLUSERSPROFILE", saved_allusers, MAX_PATH);
    int had_allusers = (saved_au_len > 0 && saved_au_len < MAX_PATH);

    WCHAR saved_cwd[MAX_PATH];
    DWORD saved_cwd_len = GetCurrentDirectoryW(MAX_PATH, saved_cwd);
    CHECK(saved_cwd_len > 0 && saved_cwd_len < MAX_PATH);

    WCHAR tmp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 96);

    WCHAR root[MAX_PATH], d_ms[MAX_PATH], d_win[MAX_PATH], d_wer[MAX_PATH];
    WCHAR d_queue[MAX_PATH], d_arch[MAX_PATH], d_rep[MAX_PATH], f_wer[MAX_PATH];
    WCHAR cwd_dir[MAX_PATH], cwd_key[MAX_PATH];

    join2(root, MAX_PATH, tmp_dir, L"wer_submit627_guest");
    join2(d_ms, MAX_PATH, root, L"Microsoft");
    join2(d_win, MAX_PATH, d_ms, L"Windows");
    join2(d_wer, MAX_PATH, d_win, L"WER");
    join2(d_queue, MAX_PATH, d_wer, L"ReportQueue");
    join2(d_arch, MAX_PATH, d_wer, L"ReportArchive");
    join2(d_rep, MAX_PATH, d_queue, kReportKey);
    join2(f_wer, MAX_PATH, d_rep, L"Report.wer");
    join2(cwd_dir, MAX_PATH, tmp_dir, L"wer_submit627_cwd");
    join2(cwd_key, MAX_PATH, cwd_dir, kReportKey);

    CHECK(ensure_dir(root) && ensure_dir(d_ms) && ensure_dir(d_win) && ensure_dir(d_wer));
    CHECK(ensure_dir(d_queue) && ensure_dir(d_arch) && ensure_dir(d_rep));
    CHECK(write_utf16le_bom(f_wer, kReportWer));

    /* Set guest SysprepLock so WER submission terminates cleanly as WerDisabled (5). */
    HKEY h_lock = NULL;
    DWORD lock_disp = 0;
    CHECK(RegCreateKeyExW(
              HKEY_LOCAL_MACHINE, kSysprepLock, 0, NULL, 0,
              KEY_ALL_ACCESS, NULL, &h_lock, &lock_disp) == ERROR_SUCCESS);
    CHECK(h_lock != NULL);
    CHECK(RegCloseKey(h_lock) == ERROR_SUCCESS);

    /* Move CWD to an empty temp subdir lacking CrashTest627 (retail relative update ignores miss). */
    CHECK(ensure_dir(cwd_dir));
    CHECK(GetFileAttributesW(cwd_key) == INVALID_FILE_ATTRIBUTES);
    CHECK(SetCurrentDirectoryW(cwd_dir));
    CHECK(SetEnvironmentVariableW(L"ALLUSERSPROFILE", root));

    /* 1. Open machine queue, load report, set flags 0x40100, and register callback. */
    HANDLE store = NULL;
    CHECK(p_WerpOpenMachineQueue(&store) == G_HR_OK && store != NULL);

    HANDLE r = NULL;
    CHECK(p_WerpLoadReport(store, kReportKey, &r, 0, FALSE) == G_HR_OK && r != NULL);
    CHECK(p_WerpSetReportFlags(r, 0x00040100u) == G_HR_OK);

    G_CB_CTX cb;
    init_cb_ctx(&cb, store, kReportKey, r, TRUE);
    CHECK(p_WerpSetCallBack(r, (void *)submit_cb, &cb) == G_HR_OK);

    /* 2. Reject unsupported UI/flags (E_NOTIMPL), invalid output and null store (E_INVALIDARG). */
    DWORD dummy_ui = 0;
    DWORD result = 0xDEADBEEFu;
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, r, &dummy_ui, NULL, 0, &result)
          == G_HR_NOTIMPL);
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, r, NULL, NULL, 1u, &result)
          == G_HR_NOTIMPL);
    CHECK(p_WerpSubmitReportFromStore(store, L"Other", r, NULL, NULL, 0, NULL)
          == G_HR_INVALIDARG);
    CHECK(CreateDirectoryW(cwd_key, NULL));
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, r, NULL, NULL, 0, &result)
          == G_HR_NOTIMPL);
    CHECK(verify_dir_entries(cwd_key, NULL) && RemoveDirectoryW(cwd_key));
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, r, NULL, NULL, 0, (DWORD *)(uintptr_t)1)
          == G_HR_INVALIDARG);
    CHECK(p_WerpSubmitReportFromStore(NULL, kReportKey, r, NULL, NULL, 0, &result)
          == G_HR_INVALIDARG);
    CHECK(result == G_WER_RES_FAILED);
    CHECK(cb.count == 0);

    /* 3. Live submit: S_OK + WerDisabled (5), Event 7 (+0x18 raw 0x1b0003),
     *    masked flags 0x100, reentrant duplicate -> 0x8007139f / 4, single event. */
    result = 0xDEADBEEFu;
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, r, NULL, NULL, 0, &result) == G_HR_OK);
    CHECK(result == G_WER_RES_DISABLED);
    CHECK(cb.count == 1);
    CHECK(cb.handle_matched && cb.cancel_null && cb.reserved_all_zero);
    CHECK(cb.events[0] == G_WER_CB_FINAL);
    CHECK(cb.raw_status[0] == G_WER_S_DISABLED_RAW);
    CHECK(cb.flags_hr == G_HR_OK && cb.flags_seen == 0x00000100u);
    CHECK(cb.reentrant_hr == G_HR_INVALID_STATE && cb.reentrant_res == G_WER_RES_FAILED);
    DWORD resolved = 0xffffffff;
    CHECK(p_WerpGetReportFinalConsent(r, &resolved) == G_HR_OK && resolved == 0);

    /* 4. Second submission on the same HREPORT also returns 0x8007139f, result 4, no new event. */
    cb.do_reentrant = FALSE;
    result = 0xDEADBEEFu;
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, r, NULL, NULL, 0, &result)
          == G_HR_INVALID_STATE);
    CHECK(result == G_WER_RES_FAILED);
    CHECK(cb.count == 1);

    /* Store Report.wer is unchanged, no archive created, CWD remained clean. */
    CHECK(verify_utf16le_bom(f_wer, kReportWer));
    CHECK(verify_dir_entries(d_rep, L"Report.wer"));
    CHECK(verify_dir_entries(d_queue, kReportKey));
    CHECK(verify_dir_entries(d_arch, NULL));
    CHECK(verify_dir_entries(cwd_dir, NULL));
    CHECK(p_WerReportCloseHandle(r) == G_HR_OK);
    CHECK(FAILED(p_WerpSubmitReportFromStore(store, kReportKey, r, NULL, NULL, 0, &result)));
    CHECK(result == G_WER_RES_FAILED);

    /* 5. Second HREPORT from same key: pre-cancel via WerpReportCancel -> S_OK, 6, no event. */
    HANDLE r2 = NULL;
    CHECK(p_WerpLoadReport(store, kReportKey, &r2, 0, FALSE) == G_HR_OK && r2 != NULL);
    G_CB_CTX cb2;
    init_cb_ctx(&cb2, store, kReportKey, r2, FALSE);
    CHECK(p_WerpSetCallBack(r2, (void *)submit_cb, &cb2) == G_HR_OK);
    CHECK(p_WerpReportCancel(r2) == G_HR_OK);
    result = 0xDEADBEEFu;
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, r2, NULL, NULL, 0, &result) == G_HR_OK);
    CHECK(result == G_WER_RES_CANCELLED);
    CHECK(cb2.count == 0);
    CHECK(p_WerReportCloseHandle(r2) == G_HR_OK);

    /* 6. Named mutex Global\<ReportIdentifier> held by another guest thread ->
     *    HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS), 4; then release and submit cleanly. */
    HANDLE r3 = NULL;
    CHECK(p_WerpLoadReport(store, kReportKey, &r3, 0, FALSE) == G_HR_OK && r3 != NULL);
    G_CB_CTX cb3;
    init_cb_ctx(&cb3, store, kReportKey, r3, FALSE);
    CHECK(p_WerpSetCallBack(r3, (void *)submit_cb, &cb3) == G_HR_OK);

    G_MUTEX_CTX mctx;
    memset(&mctx, 0, sizeof(mctx));
    mctx.ev_held = CreateEventW(NULL, TRUE, FALSE, NULL);
    mctx.ev_release = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(mctx.ev_held != NULL && mctx.ev_release != NULL);

    HANDLE th = CreateThread(NULL, 0, mutex_holder_proc, &mctx, 0, NULL);
    CHECK(th != NULL);
    DWORD w_held = WaitForSingleObject(mctx.ev_held, G_WAIT_MS);

    DWORD res_busy = 0xDEADBEEFu;
    HRESULT hr_busy = E_FAIL;
    DWORD count_busy = 0xFFFFFFFFu;
    if (w_held == WAIT_OBJECT_0 && mctx.held_ok == 1) {
        hr_busy = p_WerpSubmitReportFromStore(store, kReportKey, r3, NULL, NULL, 0, &res_busy);
        count_busy = cb3.count;
    }

    CHECK(SetEvent(mctx.ev_release));
    DWORD w_join = WaitForSingleObject(th, G_WAIT_MS);
    CHECK(CloseHandle(th));
    CHECK(CloseHandle(mctx.ev_held));
    CHECK(CloseHandle(mctx.ev_release));

    CHECK(w_held == WAIT_OBJECT_0 && mctx.held_ok == 1);
    CHECK(w_join == WAIT_OBJECT_0 && mctx.released_ok == 1);
    CHECK(hr_busy == hr_already_exists && res_busy == G_WER_RES_FAILED && count_busy == 0);

    result = 0xDEADBEEFu;
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, r3, NULL, NULL, 0, &result) == G_HR_OK);
    CHECK(result == G_WER_RES_DISABLED);
    CHECK(cb3.count == 1);
    CHECK(cb3.handle_matched && cb3.cancel_null && cb3.reserved_all_zero);
    CHECK(cb3.events[0] == G_WER_CB_FINAL && cb3.raw_status[0] == G_WER_S_DISABLED_RAW);
    CHECK(cb3.flags_hr == G_HR_OK && cb3.flags_seen == 0x00000100u);
    CHECK(p_WerReportCloseHandle(r3) == G_HR_OK);

    /* NULL HREPORT loads an independent, single-use report on every call.
     * Replacing the source with a deny-read lease must prevent that load. */
    HANDLE deny = CreateFileW(f_wer, GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(deny != INVALID_HANDLE_VALUE);
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, NULL, NULL, NULL, 0, &result)
          == HRESULT_FROM_WIN32(ERROR_SHARING_VIOLATION));
    CHECK(result == G_WER_RES_FAILED && CloseHandle(deny));
    for (int i = 0; i < 2; ++i) {
        CHECK(p_WerpSubmitReportFromStore(store, kReportKey, NULL, NULL, NULL, 0, &result) == G_HR_OK);
        CHECK(result == G_WER_RES_DISABLED);
    }

    /* The result pointer is optional. Closing the WER mutex handle does
     * not release ownership observed through another handle. */
    HANDLE existing = CreateMutexW(NULL, FALSE, kReportMutex);
    CHECK(existing && GetLastError() != ERROR_ALREADY_EXISTS);
    HANDLE r4 = NULL;
    CHECK(p_WerpLoadReport(store, kReportKey, &r4, 0, FALSE) == G_HR_OK);
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, r4, NULL, NULL, 0, NULL) == G_HR_OK);
    CHECK(ReleaseMutex(existing) && !ReleaseMutex(existing));
    CHECK(CloseHandle(existing));
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, r4, NULL, NULL, 0, NULL) == G_HR_INVALID_STATE);
    CHECK(p_WerReportCloseHandle(r4) == G_HR_OK);

    /* Copyout follows Event 7 and must preserve replacement pages. */
    HANDLE r5 = NULL;
    CHECK(p_WerpLoadReport(store, kReportKey, &r5, 0, FALSE) == G_HR_OK);
    init_cb_ctx(&cb, store, kReportKey, r5, FALSE);
    cb.retire_result = VirtualAlloc(NULL, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(cb.retire_result);
    *cb.retire_result = 0xdeadbeef;
    CHECK(p_WerpSetCallBack(r5, (void *)submit_cb, &cb) == G_HR_OK);
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, r5, NULL, NULL, 0, cb.retire_result)
          == G_HR_INVALIDARG);
    CHECK(cb.count == 1 && cb.replaced && *cb.retire_result == 0xabcdef12);
    CHECK(VirtualFree(cb.retire_result, 0, MEM_RELEASE));
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, r5, NULL, NULL, 0, &result)
          == G_HR_INVALID_STATE && result == G_WER_RES_FAILED);
    CHECK(verify_utf16le_bom(f_wer, kReportWer));
    CHECK(verify_dir_entries(d_arch, NULL));
    CHECK(verify_dir_entries(cwd_dir, NULL));

    /* 7. Cleanup guest store, SysprepLock key, environment, CWD, and temp tree. */
    p_WerpCloseStore(store);
    CHECK(p_WerpSubmitReportFromStore(store, kReportKey, r5, NULL, NULL, 0, &result)
          == G_HR_INVALIDARG);
    CHECK(p_WerReportCloseHandle(r5) == G_HR_OK);
    if (lock_disp == REG_CREATED_NEW_KEY) {
        CHECK(RegDeleteKeyW(HKEY_LOCAL_MACHINE, kSysprepLock) == ERROR_SUCCESS);
    }
    CHECK(SetEnvironmentVariableW(L"ALLUSERSPROFILE", had_allusers ? saved_allusers : NULL));
    CHECK(SetCurrentDirectoryW(saved_cwd));

    CHECK(DeleteFileW(f_wer));
    CHECK(RemoveDirectoryW(d_rep));
    CHECK(RemoveDirectoryW(d_queue));
    CHECK(RemoveDirectoryW(d_arch));
    CHECK(RemoveDirectoryW(d_wer));
    CHECK(RemoveDirectoryW(d_win));
    CHECK(RemoveDirectoryW(d_ms));
    CHECK(RemoveDirectoryW(root));
    CHECK(RemoveDirectoryW(cwd_dir));

    CHECK(FreeLibrary(wer));
    puts("PASS zero_submit627");
    return 0;
}
