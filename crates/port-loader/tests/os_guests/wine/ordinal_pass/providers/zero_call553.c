// Verified Win64 dynamic guest test for guest-local per-thread call context
// metadata in sspicli.dll (no network, credentials, auth, or host data):
//   LONG WINAPI SeciAllocateAndSetCallFlags(ULONG flags, BOOL *allocated)
//   LONG WINAPI SeciAllocateAndSetIPAddress(const void *bytes, ULONG len, BOOL *allocated)
//   VOID WINAPI SeciFreeCallContext(VOID)
//
// Retail AMD64 reference: sspicli.dll 10.0.26100.712 (ImageBase 0x180000000):
//   - TLS slot init (RVA 0x53a7): TlsAlloc stored at 0x180040c28.
//   - Alloc helper (RVA 0x131b4): TlsGetValue(slot), clears *allocated = 0; if NULL,
//     allocates LocalAlloc(LPTR=0x40, 0x30), stores via TlsSetValue, sets *allocated = 1.
//   - SeciAllocateAndSetCallFlags (RVA 0x12ff0): NULL allocated -> 0x8009035D; clears
//     *allocated = 0; gets/allocates 0x30-byte TLS record; writes flags at +0x20 -> 0.
//   - SeciAllocateAndSetIPAddress (RVA 0x12d40 -> 0x14230 SeciAllocateAndSetCallTarget
//     with target=NULL): NULL bytes or NULL allocated -> 0x8009035D (allocated untouched);
//     clears *allocated = 0; unsigned len > 0x20 -> 0x80090300 (before allocating);
//     gets/allocates 0x30-byte TLS record; memcpy(rec, bytes, len) preserving tail -> 0.
//   - SeciFreeCallContext (RVA 0x10290): TlsGetValue(slot); if non-NULL, LocalFree(+0x28)
//     when non-NULL, LocalFree(rec), TlsSetValue(slot, NULL). Safe no-op when NULL.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define Z_SEC_E_OK                  ((LONG)0x00000000L)
#define Z_SEC_E_INSUFFICIENT_MEMORY ((LONG)0x80090300L)
#define Z_SEC_E_INVALID_PARAMETER   ((LONG)0x8009035DL)
#define Z_TLS_SCAN_SLOTS            64u
#define Z_CTX_SIZE                  0x30u
#define Z_IP_MAX                    0x20u
#define Z_FLAGS_OFF                 0x20u
#define Z_TAIL_OFF                  0x24u
#define Z_TAIL_LEN                  0x0Cu
#define Z_PAGE_STRIDE               0x4000u

typedef LONG (WINAPI *PFN_SeciAllocateAndSetCallFlags)(ULONG, BOOL *);
typedef LONG (WINAPI *PFN_SeciAllocateAndSetIPAddress)(const void *, ULONG, BOOL *);
typedef VOID (WINAPI *PFN_SeciFreeCallContext)(VOID);

static void wr_u32(void *dst, ULONG val) {
    memcpy(dst, &val, sizeof(val));
}

static ULONG rd_u32(const void *src) {
    ULONG v = 0u;
    memcpy(&v, src, sizeof(v));
    return v;
}

static int is_zero_bytes(const BYTE *p, size_t n) {
    for (size_t i = 0u; i < n; i++) {
        if (p[i] != 0u) return 0;
    }
    return 1;
}

static void fill_pattern(BYTE *dst, size_t n, BYTE seed, BYTE step) {
    for (size_t i = 0u; i < n; i++) {
        dst[i] = (BYTE)(seed + (BYTE)(i * step));
    }
}

static void snapshot_tls(void *slots[Z_TLS_SCAN_SLOTS]) {
    for (DWORD i = 0u; i < Z_TLS_SCAN_SLOTS; i++) {
        slots[i] = TlsGetValue(i);
    }
}

static int tls_matches(void *const expected[Z_TLS_SCAN_SLOTS]) {
    for (DWORD i = 0u; i < Z_TLS_SCAN_SLOTS; i++) {
        if (TlsGetValue(i) != expected[i]) return 0;
    }
    return 1;
}

typedef struct {
    PFN_SeciAllocateAndSetCallFlags pSetFlags;
    PFN_SeciAllocateAndSetIPAddress pSetIP;
    PFN_SeciFreeCallContext         pFree;
    DWORD                           tls_slot;
    const BYTE                     *main_rec;
    HANDLE                          ev_ready;
    HANDLE                          ev_go;
    BYTE                            worker_ip[11];
    ULONG                           worker_flags;
    LPVOID                          parent_fiber;
    int                             ok;
} WorkerCtx;

static VOID WINAPI update_in_fiber(LPVOID param) {
    WorkerCtx *w = (WorkerCtx *)param;
    BOOL allocated = 9;
    w->ok = TlsGetValue(w->tls_slot) == w->main_rec &&
        w->pSetFlags(w->worker_flags, &allocated) == Z_SEC_E_OK && allocated == 0;
    SwitchToFiber(w->parent_fiber);
}

static DWORD WINAPI worker_thread(LPVOID param) {
    WorkerCtx *w = (WorkerCtx *)param;
    CHECK(TlsGetValue(w->tls_slot) == NULL);

    /* Freeing on a thread with no context must be a safe no-op. */
    w->pFree();
    CHECK(TlsGetValue(w->tls_slot) == NULL);

    BOOL allocated = 0x5A5A5A5A;
    CHECK(w->pSetIP(w->worker_ip, (ULONG)sizeof(w->worker_ip), &allocated) == Z_SEC_E_OK);
    CHECK(allocated == 1);

    BYTE *wrec = (BYTE *)TlsGetValue(w->tls_slot);
    CHECK(wrec != NULL && wrec != w->main_rec);
    CHECK(LocalSize((HLOCAL)wrec) == Z_CTX_SIZE);
    CHECK(memcmp(wrec, w->worker_ip, sizeof(w->worker_ip)) == 0);
    CHECK(is_zero_bytes(wrec + sizeof(w->worker_ip), Z_CTX_SIZE - sizeof(w->worker_ip)));

    allocated = 0x13572468;
    CHECK(w->pSetFlags(w->worker_flags, &allocated) == Z_SEC_E_OK);
    CHECK(allocated == 0);
    CHECK(TlsGetValue(w->tls_slot) == wrec);
    CHECK(rd_u32(wrec + Z_FLAGS_OFF) == w->worker_flags);
    CHECK(is_zero_bytes(wrec + Z_TAIL_OFF, Z_TAIL_LEN));

    CHECK(SetEvent(w->ev_ready) != FALSE);
    CHECK(WaitForSingleObject(w->ev_go, 5000u) == WAIT_OBJECT_0);

    /* Main thread's concurrent updates must not disturb worker's record. */
    CHECK(TlsGetValue(w->tls_slot) == wrec);
    CHECK(LocalSize((HLOCAL)wrec) == Z_CTX_SIZE);
    CHECK(memcmp(wrec, w->worker_ip, sizeof(w->worker_ip)) == 0);
    CHECK(is_zero_bytes(wrec + sizeof(w->worker_ip), Z_IP_MAX - sizeof(w->worker_ip)));
    CHECK(rd_u32(wrec + Z_FLAGS_OFF) == w->worker_flags);
    CHECK(is_zero_bytes(wrec + Z_TAIL_OFF, Z_TAIL_LEN));

    w->pFree();
    CHECK(TlsGetValue(w->tls_slot) == NULL);
    w->pFree();
    CHECK(TlsGetValue(w->tls_slot) == NULL);

    w->ok = 1;
    return 0u;
}

int main(void) {
    CHECK(sizeof(void *) == 8u && sizeof(BOOL) == 4u && sizeof(ULONG) == 4u);

    HMODULE sspi = LoadLibraryW(L"sspicli.dll");
    CHECK(sspi != NULL);

    PFN_SeciAllocateAndSetCallFlags pSetFlags =
        (PFN_SeciAllocateAndSetCallFlags)(void *)GetProcAddress(sspi, "SeciAllocateAndSetCallFlags");
    PFN_SeciAllocateAndSetIPAddress pSetIP =
        (PFN_SeciAllocateAndSetIPAddress)(void *)GetProcAddress(sspi, "SeciAllocateAndSetIPAddress");
    PFN_SeciFreeCallContext pFree =
        (PFN_SeciFreeCallContext)(void *)GetProcAddress(sspi, "SeciFreeCallContext");
    CHECK(pSetFlags != NULL && pSetIP != NULL && pFree != NULL);
    CHECK((void *)pSetFlags != (void *)pSetIP &&
          (void *)pSetFlags != (void *)pFree &&
          (void *)pSetIP != (void *)pFree);

    /* Warm heap once before taking the TLS differential baseline. */
    HLOCAL warm = LocalAlloc(LPTR, Z_CTX_SIZE);
    CHECK(warm != NULL && LocalFree(warm) == NULL);

    BYTE pat16[16], pat32_a[32], pat32_b[32], pat5[5], pat13[13], pat1[1];
    fill_pattern(pat16, sizeof(pat16), 0x11u, 0x07u);
    fill_pattern(pat32_a, sizeof(pat32_a), 0xA0u, 0x03u);
    fill_pattern(pat32_b, sizeof(pat32_b), 0x41u, 0x05u);
    fill_pattern(pat5, sizeof(pat5), 0xC1u, 0x11u);
    fill_pattern(pat13, sizeof(pat13), 0x73u, 0x09u);
    pat1[0] = 0xE7u;

    /* 1. Pre-allocation free and NULL / oversize errors allocate no TLS slot. */
    void *before[Z_TLS_SCAN_SLOTS];
    snapshot_tls(before);

    /* The local provider reserves an inline slot lazily. A failed reservation
       must not disable subsequent calls after the guest returns a slot. */
    DWORD held[Z_TLS_SCAN_SLOTS + 1u], count = 0;
    do {
        held[count] = TlsAlloc();
        CHECK(held[count] != TLS_OUT_OF_INDEXES);
    } while (held[count++] < Z_TLS_SCAN_SLOTS);
    BOOL allocated = 9;
    CHECK(pSetFlags(7u, &allocated) == Z_SEC_E_INSUFFICIENT_MEMORY && allocated == 0);
    while (count) CHECK(TlsFree(held[--count]));
    SetLastError(41);
    pFree();
    CHECK(GetLastError() == 0);
    pFree();
    CHECK(tls_matches(before));

    allocated = 0x13572468;
    SetLastError(42);
    CHECK(pSetFlags(0x11223344u, NULL) == Z_SEC_E_INVALID_PARAMETER);
    CHECK(GetLastError() == 42);
    CHECK(pSetIP(NULL, 0u, NULL) == Z_SEC_E_INVALID_PARAMETER);
    CHECK(pSetIP(NULL, 0u, &allocated) == Z_SEC_E_INVALID_PARAMETER && allocated == 0x13572468);
    CHECK(pSetIP(NULL, 8u, &allocated) == Z_SEC_E_INVALID_PARAMETER && allocated == 0x13572468);
    CHECK(pSetIP(NULL, Z_IP_MAX + 1u, &allocated) == Z_SEC_E_INVALID_PARAMETER &&
          allocated == 0x13572468);
    CHECK(pSetIP(pat16, 8u, NULL) == Z_SEC_E_INVALID_PARAMETER);
    CHECK(pSetIP(pat16, Z_IP_MAX + 1u, NULL) == Z_SEC_E_INVALID_PARAMETER);

    allocated = 0x5A5A5A5A;
    CHECK(pSetIP(pat32_a, Z_IP_MAX + 1u, &allocated) == Z_SEC_E_INSUFFICIENT_MEMORY &&
          allocated == 0);
    allocated = 0x5A5A5A5A;
    CHECK(pSetIP(pat32_a, 0x80000000u, &allocated) == Z_SEC_E_INSUFFICIENT_MEMORY &&
          allocated == 0);
    allocated = 0x5A5A5A5A;
    CHECK(pSetIP(pat32_a, 0xFFFFFFFFu, &allocated) == Z_SEC_E_INSUFFICIENT_MEMORY &&
          allocated == 0);
    CHECK(tls_matches(before));

    /* 2. Differential scan of TLS slots 0..63 on first allocation via CallFlags;
          inspect only the newly populated pointer (never dereference unrelated slots). */
    snapshot_tls(before);
    allocated = 0x24681357;
    CHECK(pSetFlags(0x13572468u, &allocated) == Z_SEC_E_OK && allocated == 1);

    DWORD tls_slot = TLS_OUT_OF_INDEXES;
    BYTE *rec = NULL;
    int changed = 0;
    for (DWORD i = 0u; i < Z_TLS_SCAN_SLOTS; i++) {
        void *v = TlsGetValue(i);
        if (v != before[i]) {
            CHECK(before[i] == NULL && v != NULL);
            tls_slot = i;
            rec = (BYTE *)v;
            changed++;
        }
    }
    CHECK(changed == 1 && tls_slot < Z_TLS_SCAN_SLOTS && rec != NULL);
    CHECK(!TlsFree(tls_slot) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(LocalSize((HLOCAL)rec) == Z_CTX_SIZE);
    CHECK(is_zero_bytes(rec, Z_IP_MAX));
    CHECK(rd_u32(rec + Z_FLAGS_OFF) == 0x13572468u);
    CHECK(is_zero_bytes(rec + Z_TAIL_OFF, Z_TAIL_LEN));

    /* Reuse via other setter (IPAddress): allocated=0, flags preserved, tail zero. */
    allocated = 0x12345678;
    CHECK(pSetIP(pat16, (ULONG)sizeof(pat16), &allocated) == Z_SEC_E_OK && allocated == 0);
    CHECK(TlsGetValue(tls_slot) == rec && LocalSize((HLOCAL)rec) == Z_CTX_SIZE);
    CHECK(memcmp(rec, pat16, sizeof(pat16)) == 0);
    CHECK(is_zero_bytes(rec + sizeof(pat16), Z_IP_MAX - sizeof(pat16)));
    CHECK(rd_u32(rec + Z_FLAGS_OFF) == 0x13572468u);
    CHECK(is_zero_bytes(rec + Z_TAIL_OFF, Z_TAIL_LEN));

    /* Full 32-byte write, then short 5-byte and 0-byte writes preserve tail bytes. */
    allocated = 0x76543210;
    CHECK(pSetIP(pat32_a, (ULONG)sizeof(pat32_a), &allocated) == Z_SEC_E_OK && allocated == 0);
    CHECK(TlsGetValue(tls_slot) == rec && memcmp(rec, pat32_a, sizeof(pat32_a)) == 0);
    CHECK(rd_u32(rec + Z_FLAGS_OFF) == 0x13572468u);

    allocated = 0x76543210;
    CHECK(pSetIP(pat5, (ULONG)sizeof(pat5), &allocated) == Z_SEC_E_OK && allocated == 0);
    CHECK(TlsGetValue(tls_slot) == rec);
    CHECK(memcmp(rec, pat5, sizeof(pat5)) == 0);
    CHECK(memcmp(rec + sizeof(pat5), pat32_a + sizeof(pat5), Z_IP_MAX - sizeof(pat5)) == 0);
    CHECK(rd_u32(rec + Z_FLAGS_OFF) == 0x13572468u);
    CHECK(is_zero_bytes(rec + Z_TAIL_OFF, Z_TAIL_LEN));

    allocated = 0x76543210;
    CHECK(pSetIP(pat32_b, 0u, &allocated) == Z_SEC_E_OK && allocated == 0);
    CHECK(TlsGetValue(tls_slot) == rec);
    CHECK(memcmp(rec, pat5, sizeof(pat5)) == 0);
    CHECK(memcmp(rec + sizeof(pat5), pat32_a + sizeof(pat5), Z_IP_MAX - sizeof(pat5)) == 0);

    /* Flag updates (including 0 and 0xFFFFFFFF) reuse record and preserve IP bytes. */
    allocated = 0x55555555;
    CHECK(pSetFlags(0u, &allocated) == Z_SEC_E_OK && allocated == 0);
    CHECK(TlsGetValue(tls_slot) == rec && rd_u32(rec + Z_FLAGS_OFF) == 0u);
    allocated = 0x55555555;
    CHECK(pSetFlags(0xFFFFFFFFu, &allocated) == Z_SEC_E_OK && allocated == 0);
    CHECK(TlsGetValue(tls_slot) == rec && rd_u32(rec + Z_FLAGS_OFF) == 0xFFFFFFFFu);
    CHECK(memcmp(rec, pat5, sizeof(pat5)) == 0);
    CHECK(memcmp(rec + sizeof(pat5), pat32_a + sizeof(pat5), Z_IP_MAX - sizeof(pat5)) == 0);

    /* Errors with an active context leave the record and its contents intact. */
    CHECK(pSetFlags(0x88776655u, NULL) == Z_SEC_E_INVALID_PARAMETER);
    allocated = 0x33445566;
    CHECK(pSetIP(NULL, 4u, &allocated) == Z_SEC_E_INVALID_PARAMETER && allocated == 0x33445566);
    CHECK(pSetIP(pat32_b, 4u, NULL) == Z_SEC_E_INVALID_PARAMETER);
    allocated = 0x33445566;
    CHECK(pSetIP(pat32_b, Z_IP_MAX + 1u, &allocated) == Z_SEC_E_INSUFFICIENT_MEMORY &&
          allocated == 0);
    CHECK(TlsGetValue(tls_slot) == rec);
    CHECK(memcmp(rec, pat5, sizeof(pat5)) == 0);
    CHECK(memcmp(rec + sizeof(pat5), pat32_a + sizeof(pat5), Z_IP_MAX - sizeof(pat5)) == 0);
    CHECK(rd_u32(rec + Z_FLAGS_OFF) == 0xFFFFFFFFu);
    CHECK(is_zero_bytes(rec + Z_TAIL_OFF, Z_TAIL_LEN));

    /* Free twice -> TLS slot NULL after each call. */
    pFree();
    CHECK(TlsGetValue(tls_slot) == NULL);
    pFree();
    CHECK(TlsGetValue(tls_slot) == NULL);

    /* 3. Reverse order: first allocation via IPAddress -> reuse via CallFlags;
          plus fresh 0-length IPAddress allocation yields all-zero 0x30 record. */
    allocated = 0x22222222;
    CHECK(pSetIP(pat5, (ULONG)sizeof(pat5), &allocated) == Z_SEC_E_OK && allocated == 1);
    rec = (BYTE *)TlsGetValue(tls_slot);
    CHECK(rec != NULL && LocalSize((HLOCAL)rec) == Z_CTX_SIZE);
    CHECK(memcmp(rec, pat5, sizeof(pat5)) == 0);
    CHECK(is_zero_bytes(rec + sizeof(pat5), Z_CTX_SIZE - sizeof(pat5)));

    allocated = 0x33333333;
    CHECK(pSetFlags(0x00C0FFEEu, &allocated) == Z_SEC_E_OK && allocated == 0);
    CHECK(TlsGetValue(tls_slot) == rec);
    CHECK(memcmp(rec, pat5, sizeof(pat5)) == 0);
    CHECK(is_zero_bytes(rec + sizeof(pat5), Z_IP_MAX - sizeof(pat5)));
    CHECK(rd_u32(rec + Z_FLAGS_OFF) == 0x00C0FFEEu);
    CHECK(is_zero_bytes(rec + Z_TAIL_OFF, Z_TAIL_LEN));

    pFree();
    CHECK(TlsGetValue(tls_slot) == NULL);

    allocated = 0;
    CHECK(pSetIP(pat1, 0u, &allocated) == Z_SEC_E_OK && allocated == 1);
    rec = (BYTE *)TlsGetValue(tls_slot);
    CHECK(rec != NULL && LocalSize((HLOCAL)rec) == Z_CTX_SIZE && is_zero_bytes(rec, Z_CTX_SIZE));
    pFree();
    CHECK(TlsGetValue(tls_slot) == NULL);

    /* 4. Thread isolation: main and worker hold independent live TLS records. */
    allocated = 0;
    CHECK(pSetIP(pat32_a, (ULONG)sizeof(pat32_a), &allocated) == Z_SEC_E_OK && allocated == 1);
    BYTE *main_rec = (BYTE *)TlsGetValue(tls_slot);
    CHECK(main_rec != NULL && LocalSize((HLOCAL)main_rec) == Z_CTX_SIZE);
    allocated = 0x11111111;
    CHECK(pSetFlags(0xA1B2C3D4u, &allocated) == Z_SEC_E_OK && allocated == 0);

    WorkerCtx wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.pSetFlags = pSetFlags;
    wctx.pSetIP = pSetIP;
    wctx.pFree = pFree;
    wctx.tls_slot = tls_slot;
    wctx.main_rec = main_rec;
    wctx.ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    wctx.ev_go = CreateEventW(NULL, TRUE, FALSE, NULL);
    fill_pattern(wctx.worker_ip, sizeof(wctx.worker_ip), 0x31u, 0x0Bu);
    wctx.worker_flags = 0x5E6F7A8Bu;
    CHECK(wctx.ev_ready != NULL && wctx.ev_go != NULL);

    HANDLE th = CreateThread(NULL, 0u, worker_thread, &wctx, 0u, NULL);
    CHECK(th != NULL);

    HANDLE waits[2] = { wctx.ev_ready, th };
    CHECK(WaitForMultipleObjects(2u, waits, FALSE, 5000u) == WAIT_OBJECT_0);

    /* Main record intact while worker is live; update main while worker holds its record. */
    CHECK(TlsGetValue(tls_slot) == main_rec);
    CHECK(memcmp(main_rec, pat32_a, sizeof(pat32_a)) == 0);
    CHECK(rd_u32(main_rec + Z_FLAGS_OFF) == 0xA1B2C3D4u);

    allocated = 0x44444444;
    CHECK(pSetIP(pat5, (ULONG)sizeof(pat5), &allocated) == Z_SEC_E_OK && allocated == 0);
    allocated = 0x44444444;
    CHECK(pSetFlags(0x01020304u, &allocated) == Z_SEC_E_OK && allocated == 0);

    CHECK(SetEvent(wctx.ev_go) != FALSE);
    CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
    DWORD exit_code = 1u;
    CHECK(GetExitCodeThread(th, &exit_code) != FALSE && exit_code == 0u && wctx.ok == 1);
    CHECK(CloseHandle(th) != FALSE);
    CHECK(CloseHandle(wctx.ev_ready) != FALSE);
    CHECK(CloseHandle(wctx.ev_go) != FALSE);

    /* Main record still intact after worker freed its own context and exited. */
    CHECK(TlsGetValue(tls_slot) == main_rec);
    CHECK(memcmp(main_rec, pat5, sizeof(pat5)) == 0);
    CHECK(memcmp(main_rec + sizeof(pat5), pat32_a + sizeof(pat5), Z_IP_MAX - sizeof(pat5)) == 0);
    CHECK(rd_u32(main_rec + Z_FLAGS_OFF) == 0x01020304u);
    CHECK(is_zero_bytes(main_rec + Z_TAIL_OFF, Z_TAIL_LEN));

    /* TLS belongs to the guest thread, including across stack switches. */
    wctx.ok = 0;
    wctx.parent_fiber = ConvertThreadToFiber(NULL);
    CHECK(wctx.parent_fiber != NULL);
    LPVOID child = CreateFiber(0, update_in_fiber, &wctx);
    CHECK(child != NULL);
    SwitchToFiber(child);
    DeleteFiber(child);
    CHECK(ConvertFiberToThread());
    CHECK(wctx.ok && TlsGetValue(tls_slot) == main_rec);
    CHECK(rd_u32(main_rec + Z_FLAGS_OFF) == wctx.worker_flags);

    pFree();
    CHECK(TlsGetValue(tls_slot) == NULL);
    pFree();
    CHECK(TlsGetValue(tls_slot) == NULL);

    /* 5. Odd-aligned and guarded inputs/outputs across 0x4000 page boundaries:
          page0 (RW) | page1 (NOACCESS) | page2 (READONLY) | page3 (NOACCESS). */
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, 4u * Z_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *page1 = pages + Z_PAGE_STRIDE;
    BYTE *page2 = pages + 2u * Z_PAGE_STRIDE;
    BYTE *page3 = pages + 3u * Z_PAGE_STRIDE;

    memcpy(page2 + 1u, pat32_a, sizeof(pat32_a));
    memcpy(page3 - sizeof(pat32_b), pat32_b, sizeof(pat32_b));

    DWORD old_prot = 0u;
    CHECK(VirtualProtect(page1, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);
    CHECK(VirtualProtect(page2, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot) != FALSE);
    CHECK(VirtualProtect(page3, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);

    /* 5a. Odd-aligned (+1) input and output stack buffers with canary bytes. */
    BYTE out_buf[sizeof(BOOL) + 2u];
    BYTE in_buf[Z_IP_MAX + 2u];
    memset(out_buf, 0xA5, sizeof(out_buf));
    memset(in_buf, 0x5A, sizeof(in_buf));
    memcpy(in_buf + 1u, pat32_a, sizeof(pat32_a));
    BOOL *odd_out = (BOOL *)(void *)(out_buf + 1u);

    wr_u32(odd_out, 0x11223344u);
    CHECK(pSetFlags(0x22446688u, odd_out) == Z_SEC_E_OK);
    CHECK(rd_u32(odd_out) == 1u && out_buf[0] == 0xA5u && out_buf[sizeof(out_buf) - 1u] == 0xA5u);
    rec = (BYTE *)TlsGetValue(tls_slot);
    CHECK(rec != NULL && LocalSize((HLOCAL)rec) == Z_CTX_SIZE);
    CHECK(is_zero_bytes(rec, Z_IP_MAX) && rd_u32(rec + Z_FLAGS_OFF) == 0x22446688u);

    wr_u32(odd_out, 0x5A5A5A5Au);
    CHECK(pSetIP(in_buf + 1u, 19u, odd_out) == Z_SEC_E_OK);
    CHECK(rd_u32(odd_out) == 0u && out_buf[0] == 0xA5u && out_buf[sizeof(out_buf) - 1u] == 0xA5u);
    CHECK(in_buf[0] == 0x5Au && in_buf[sizeof(in_buf) - 1u] == 0x5Au);
    CHECK(TlsGetValue(tls_slot) == rec && memcmp(rec, pat32_a, 19u) == 0);
    CHECK(pSetFlags(0u, (BOOL *)(void *)(page1 - 2u)) == Z_SEC_E_INVALID_PARAMETER);
    CHECK(pSetIP(page1 - 1u, 2u, odd_out) == Z_SEC_E_INVALID_PARAMETER);
    CHECK(rd_u32(odd_out) == 0u && rd_u32(rec + Z_FLAGS_OFF) == 0x22446688u);
    CHECK(memcmp(rec, pat32_a, 19u) == 0);
    CHECK(is_zero_bytes(rec + 19u, Z_IP_MAX - 19u));

    wr_u32(odd_out, 0x66778899u);
    CHECK(pSetIP(NULL, 4u, odd_out) == Z_SEC_E_INVALID_PARAMETER);
    CHECK(rd_u32(odd_out) == 0x66778899u && out_buf[0] == 0xA5u &&
          out_buf[sizeof(out_buf) - 1u] == 0xA5u);

    /* Oversize len > 0x20 rejects before reading guarded NOACCESS input bytes. */
    wr_u32(odd_out, 0x12344321u);
    CHECK(pSetIP(page1, Z_IP_MAX + 1u, odd_out) == Z_SEC_E_INSUFFICIENT_MEMORY);
    CHECK(rd_u32(odd_out) == 0u && out_buf[0] == 0xA5u && out_buf[sizeof(out_buf) - 1u] == 0xA5u);
    CHECK(TlsGetValue(tls_slot) == rec && memcmp(rec, pat32_a, 19u) == 0);

    pFree();
    CHECK(TlsGetValue(tls_slot) == NULL);

    /* 5b. Flush-at-0x4000-edge outputs (aligned page1-4 and odd page1-5) and
           PAGE_READONLY inputs (odd page2+1 and flush page3-32). */
    page1[-5] = 0x6Cu;
    BOOL *edge_out = (BOOL *)(void *)(page1 - sizeof(BOOL));
    wr_u32(edge_out, 0x55667788u);
    CHECK(pSetFlags(0x31415926u, edge_out) == Z_SEC_E_OK);
    CHECK(rd_u32(edge_out) == 1u && page1[-5] == 0x6Cu);
    rec = (BYTE *)TlsGetValue(tls_slot);
    CHECK(rec != NULL && LocalSize((HLOCAL)rec) == Z_CTX_SIZE);
    CHECK(is_zero_bytes(rec, Z_IP_MAX) && rd_u32(rec + Z_FLAGS_OFF) == 0x31415926u);

    wr_u32(edge_out, 0x44332211u);
    CHECK(pSetIP(page2 + 1u, (ULONG)sizeof(pat32_a), edge_out) == Z_SEC_E_OK);
    CHECK(rd_u32(edge_out) == 0u && page1[-5] == 0x6Cu);
    CHECK(TlsGetValue(tls_slot) == rec && memcmp(rec, pat32_a, sizeof(pat32_a)) == 0);

    wr_u32(edge_out, 0x44332211u);
    CHECK(pSetIP(page1, Z_IP_MAX + 1u, edge_out) == Z_SEC_E_INSUFFICIENT_MEMORY);
    CHECK(rd_u32(edge_out) == 0u && page1[-5] == 0x6Cu);

    pFree();
    CHECK(TlsGetValue(tls_slot) == NULL);

    page1[-6] = 0x7Du;
    page1[-1] = 0x8Eu;
    BOOL *odd_edge_out = (BOOL *)(void *)(page1 - sizeof(BOOL) - 1u);
    wr_u32(odd_edge_out, 0x11112222u);
    CHECK(pSetIP(page3 - sizeof(pat32_b), (ULONG)sizeof(pat32_b), odd_edge_out) == Z_SEC_E_OK);
    CHECK(rd_u32(odd_edge_out) == 1u && page1[-6] == 0x7Du && page1[-1] == 0x8Eu);
    rec = (BYTE *)TlsGetValue(tls_slot);
    CHECK(rec != NULL && LocalSize((HLOCAL)rec) == Z_CTX_SIZE);
    CHECK(memcmp(rec, pat32_b, sizeof(pat32_b)) == 0);
    CHECK(is_zero_bytes(rec + Z_FLAGS_OFF, Z_CTX_SIZE - Z_FLAGS_OFF));

    wr_u32(odd_edge_out, 0x33334444u);
    CHECK(pSetFlags(0x27182818u, odd_edge_out) == Z_SEC_E_OK);
    CHECK(rd_u32(odd_edge_out) == 0u && page1[-6] == 0x7Du && page1[-1] == 0x8Eu);
    CHECK(TlsGetValue(tls_slot) == rec && rd_u32(rec + Z_FLAGS_OFF) == 0x27182818u);

    /* 5c. Exact 0x4000 page-edge inputs flush against PAGE_NOACCESS (32, odd 13, odd 1). */
    page1[-33] = 0x9Fu;
    memcpy(page1 - sizeof(pat32_a), pat32_a, sizeof(pat32_a));
    allocated = 0x55555555;
    CHECK(pSetIP(page1 - sizeof(pat32_a), (ULONG)sizeof(pat32_a), &allocated) == Z_SEC_E_OK);
    CHECK(allocated == 0 && page1[-33] == 0x9Fu);
    CHECK(TlsGetValue(tls_slot) == rec && memcmp(rec, pat32_a, sizeof(pat32_a)) == 0);

    memcpy(page1 - sizeof(pat13), pat13, sizeof(pat13));
    allocated = 0x55555555;
    CHECK(pSetIP(page1 - sizeof(pat13), (ULONG)sizeof(pat13), &allocated) == Z_SEC_E_OK);
    CHECK(allocated == 0 && TlsGetValue(tls_slot) == rec);
    CHECK(memcmp(rec, pat13, sizeof(pat13)) == 0);
    CHECK(memcmp(rec + sizeof(pat13), pat32_a + sizeof(pat13), Z_IP_MAX - sizeof(pat13)) == 0);

    page1[-1] = pat1[0];
    allocated = 0x55555555;
    CHECK(pSetIP(page1 - 1u, 1u, &allocated) == Z_SEC_E_OK);
    CHECK(allocated == 0 && TlsGetValue(tls_slot) == rec);
    CHECK(rec[0] == pat1[0]);
    CHECK(memcmp(rec + 1u, pat13 + 1u, sizeof(pat13) - 1u) == 0);
    CHECK(memcmp(rec + sizeof(pat13), pat32_a + sizeof(pat13), Z_IP_MAX - sizeof(pat13)) == 0);
    CHECK(rd_u32(rec + Z_FLAGS_OFF) == 0x27182818u);
    CHECK(is_zero_bytes(rec + Z_TAIL_OFF, Z_TAIL_LEN));

    pFree();
    CHECK(TlsGetValue(tls_slot) == NULL);

    CHECK(VirtualFree(pages, 0u, MEM_RELEASE) != FALSE);
    CHECK(FreeLibrary(sspi) != FALSE);

    puts("PASS zero_call553");
    return 0;
}
