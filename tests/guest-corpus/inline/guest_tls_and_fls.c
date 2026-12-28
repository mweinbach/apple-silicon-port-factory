
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stdio.h>

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL: %s (line %d, err=%lu)\n", (msg), __LINE__, (unsigned long)GetLastError()); \
        fflush(stderr); \
        ExitProcess(1); \
    } \
} while (0)

static DWORD g_tls_slot = TLS_OUT_OF_INDEXES;
static DWORD g_fls_slot = FLS_OUT_OF_INDEXES;
static volatile LONG g_fls_cb_count = 0;
static volatile LONG64 g_fls_cb_sum = 0;

static void WINAPI fls_dtor(PVOID data) {
    InterlockedIncrement(&g_fls_cb_count);
    InterlockedAdd64(&g_fls_cb_sum, (LONG64)(uintptr_t)data);
}

typedef struct {
    uintptr_t tls_val;
    uintptr_t fls_val;
    int ok;
} WorkerTlsArgs;

static DWORD WINAPI tls_worker(LPVOID lp) {
    WorkerTlsArgs *a = (WorkerTlsArgs *)lp;
    if (TlsGetValue(g_tls_slot) != NULL) return 1;
    if (FlsGetValue(g_fls_slot) != NULL) return 2;
    if (!TlsSetValue(g_tls_slot, (LPVOID)a->tls_val)) return 3;
    if (a->fls_val != 0) {
        if (!FlsSetValue(g_fls_slot, (PVOID)a->fls_val)) return 4;
    }
    Sleep(20);
    if ((uintptr_t)TlsGetValue(g_tls_slot) != a->tls_val) return 5;
    if ((uintptr_t)FlsGetValue(g_fls_slot) != a->fls_val) return 6;
    a->ok = 1;
    return 0;
}

int main(void) {
    g_tls_slot = TlsAlloc();
    CHECK(g_tls_slot != TLS_OUT_OF_INDEXES, "TlsAlloc");
    CHECK(TlsGetValue(g_tls_slot) == NULL, "initial TLS value == NULL");

    /* Documented Windows rule: TlsGetValue clears LastError to ERROR_SUCCESS on success. */
    SetLastError(ERROR_ACCESS_DENIED);
    CHECK(TlsSetValue(g_tls_slot, (LPVOID)(uintptr_t)0x1001u), "TlsSetValue main");
    void *got = TlsGetValue(g_tls_slot);
    DWORD err_after = GetLastError();
    CHECK((uintptr_t)got == 0x1001u, "TlsGetValue main matches");
    CHECK(err_after == ERROR_SUCCESS, "TlsGetValue clears LastError to ERROR_SUCCESS");

    g_fls_slot = FlsAlloc(fls_dtor);
    CHECK(g_fls_slot != FLS_OUT_OF_INDEXES, "FlsAlloc");
    CHECK(FlsGetValue(g_fls_slot) == NULL, "initial FLS value == NULL");
    CHECK(FlsSetValue(g_fls_slot, (PVOID)(uintptr_t)0x300u), "FlsSetValue main");

    /* Worker 1 sets non-null FLS (0x100); Worker 2 leaves FLS NULL (callback must NOT fire for NULL). */
    WorkerTlsArgs w1 = { 0x2002u, 0x100u, 0 };
    WorkerTlsArgs w2 = { 0x3003u, 0u, 0 };
    HANDLE t1 = CreateThread(NULL, 0, tls_worker, &w1, 0, NULL);
    HANDLE t2 = CreateThread(NULL, 0, tls_worker, &w2, 0, NULL);
    CHECK(t1 && t2, "CreateThread tls_workers");
    HANDLE ts[2] = { t1, t2 };
    CHECK(WaitForMultipleObjects(2, ts, TRUE, 5000) == WAIT_OBJECT_0, "join tls_workers");
    CloseHandle(t1);
    CloseHandle(t2);
    CHECK(w1.ok == 1 && w2.ok == 1, "workers saw isolated TLS/FLS");
    CHECK((uintptr_t)TlsGetValue(g_tls_slot) == 0x1001u, "main TLS unaffected by workers");
    CHECK((uintptr_t)FlsGetValue(g_fls_slot) == 0x300u, "main FLS unaffected by workers");
    printf("CORPUS_TLS: tls_isolation_and_lasterror ok\n");

    /* Worker 1 exit should have invoked fls_dtor(0x100); Worker 2 should NOT have invoked it. */
    CHECK(g_fls_cb_count == 1 && g_fls_cb_sum == 0x100, "FLS callback fired once for non-null exiting thread");

    /* FlsFree must invoke fls_dtor(0x300) for main thread's active non-null slot. */
    CHECK(FlsFree(g_fls_slot), "FlsFree");
    CHECK(g_fls_cb_count == 2 && g_fls_cb_sum == 0x400, "FlsFree invoked FLS callback for main thread");
    CHECK(TlsFree(g_tls_slot), "TlsFree");

    printf("CORPUS_TLS: fls_thread_exit_and_free_callbacks ok\n");
    printf("CORPUS_TLS: PASS ALL\n");
    fflush(stdout);
    return 0;
}
