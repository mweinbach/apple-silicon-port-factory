// mscoree!GetProcessExecutableHeap returns a unique process-local guest
// executable heap backed by MEM_PRIVATE PAGE_EXECUTE_READWRITE pages,
// isolated from ordinary PAGE_READWRITE private heaps.
#undef _WIN32_WINNT
#include "check.h"

#define WORKERS 4

typedef HANDLE (WINAPI *GetExecHeapFn)(void);

typedef struct worker_ctx {
    GetExecHeapFn get_exec_heap;
    HANDLE ready_ev;
    HANDLE start_ev;
    HANDLE first;
    HANDLE second;
} WorkerCtx;

static DWORD WINAPI exec_heap_worker(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    if (!SetEvent(ctx->ready_ev)) return 1;
    if (WaitForSingleObject(ctx->start_ev, 5000u) != WAIT_OBJECT_0) return 2;
    ctx->first = ctx->get_exec_heap();
    ctx->second = ctx->get_exec_heap();
    return (ctx->first != NULL && ctx->first == ctx->second) ? 0 : 3;
}

static int query_mbi(const void *ptr, MEMORY_BASIC_INFORMATION *out) {
    memset(out, 0, sizeof(*out));
    CHECK(VirtualQuery(ptr, out, sizeof(*out)) == sizeof(*out));
    return 0;
}

static int scan_process_heaps(HANDLE target, DWORD *total_out, DWORD *matches_out) {
    DWORD n = GetProcessHeaps(0, NULL);
    CHECK(n >= 1u);
    HANDLE stack_buf[64];
    HANDLE *list = stack_buf;
    if (n > 64u) {
        list = (HANDLE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, (SIZE_T)n * sizeof(HANDLE));
        CHECK(list != NULL);
    }
    DWORD got = GetProcessHeaps(n, list);
    CHECK(got == n);
    DWORD matches = 0;
    for (DWORD i = 0; i < got; ++i) {
        if (list[i] == target) matches++;
    }
    if (list != stack_buf) CHECK(HeapFree(GetProcessHeap(), 0, list));
    *total_out = got;
    *matches_out = matches;
    return 0;
}

static BYTE pattern_a(size_t i) {
    return (BYTE)((i * 37u + 11u) & 0xFFu);
}

static BYTE pattern_b(size_t i) {
    return (BYTE)((0x5Au ^ (i * 13u)) & 0xFFu);
}

static BYTE pattern_norm(size_t i) {
    return (BYTE)((0x3Cu ^ (i * 7u)) & 0xFFu);
}

int main(void) {
    HMODULE mscoree = LoadLibraryW(L"mscoree.dll");
    CHECK(mscoree != NULL && is_port_builtin(mscoree));
    GetExecHeapFn get_exec_heap =
        (GetExecHeapFn)(void *)GetProcAddress(mscoree, "GetProcessExecutableHeap");
    CHECK(get_exec_heap != NULL);

    HANDLE proc_heap = GetProcessHeap();
    CHECK(proc_heap != NULL);
    DWORD heaps_before = GetProcessHeaps(0, NULL);
    CHECK(heaps_before >= 1u);

    /* Concurrent first-time access must initialize one unique process-local heap. */
    HANDLE start_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(start_ev != NULL);
    HANDLE ready_evs[WORKERS];
    HANDLE threads[WORKERS];
    WorkerCtx ctx[WORKERS];
    for (int i = 0; i < WORKERS; ++i) {
        ready_evs[i] = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(ready_evs[i] != NULL);
        ctx[i].get_exec_heap = get_exec_heap;
        ctx[i].ready_ev = ready_evs[i];
        ctx[i].start_ev = start_ev;
        ctx[i].first = NULL;
        ctx[i].second = NULL;
        threads[i] = CreateThread(NULL, 0, exec_heap_worker, &ctx[i], 0, NULL);
        CHECK(threads[i] != NULL);
    }
    CHECK(WaitForMultipleObjects(WORKERS, ready_evs, TRUE, 5000u) == WAIT_OBJECT_0);
    CHECK(SetEvent(start_ev));
    CHECK(WaitForMultipleObjects(WORKERS, threads, TRUE, 5000u) == WAIT_OBJECT_0);

    HANDLE exec_heap = ctx[0].first;
    CHECK(exec_heap != NULL && exec_heap != proc_heap);
    for (int i = 0; i < WORKERS; ++i) {
        DWORD code = 99;
        CHECK(GetExitCodeThread(threads[i], &code) && code == 0);
        CHECK(ctx[i].first == exec_heap && ctx[i].second == exec_heap);
        CHECK(CloseHandle(threads[i]));
        CHECK(CloseHandle(ready_evs[i]));
    }
    CHECK(CloseHandle(start_ev));
    CHECK(get_exec_heap() == exec_heap);

    /* Exactly one new heap was registered in GetProcessHeaps. */
    DWORD total = 0, matches = 0;
    CHECK(scan_process_heaps(exec_heap, &total, &matches) == 0);
    CHECK(total == heaps_before + 1u && matches == 1u);
    CHECK(scan_process_heaps(proc_heap, &total, &matches) == 0);
    CHECK(matches == 1u);

    /* HeapAlloc, HeapSize, HeapReAlloc data preservation, and VirtualQuery protections. */
    const SIZE_T init_len = 192;
    const SIZE_T grown_len = 20480;
    const SIZE_T shrunk_len = 96;
    const SIZE_T b_len = 64;

    BYTE *a = (BYTE *)HeapAlloc(exec_heap, HEAP_ZERO_MEMORY, init_len);
    BYTE *b = (BYTE *)HeapAlloc(exec_heap, HEAP_ZERO_MEMORY, b_len);
    CHECK(a != NULL && b != NULL && a != b);
    CHECK(HeapSize(exec_heap, 0, a) == init_len);
    CHECK(HeapSize(exec_heap, 0, b) == b_len);
    CHECK(HeapValidate(exec_heap, 0, a) && HeapValidate(exec_heap, 0, b));
    for (size_t i = 0; i < init_len; ++i) CHECK(a[i] == 0);
    for (size_t i = 0; i < init_len; ++i) a[i] = pattern_a(i);
    for (size_t i = 0; i < b_len; ++i) b[i] = pattern_b(i);

    MEMORY_BASIC_INFORMATION mbi_exec;
    CHECK(query_mbi(a, &mbi_exec) == 0);
    CHECK(mbi_exec.Type == MEM_PRIVATE && mbi_exec.State == MEM_COMMIT &&
          mbi_exec.Protect == PAGE_EXECUTE_READWRITE);
    MEMORY_BASIC_INFORMATION mbi_b;
    CHECK(query_mbi(b, &mbi_b) == 0);
    CHECK(mbi_b.Type == MEM_PRIVATE && mbi_b.State == MEM_COMMIT &&
          mbi_b.Protect == PAGE_EXECUTE_READWRITE);

    /* Grow across a 16 KiB host page boundary and verify data preservation + RWX query. */
    BYTE *a_grown = (BYTE *)HeapReAlloc(exec_heap, HEAP_ZERO_MEMORY, a, grown_len);
    CHECK(a_grown != NULL);
    CHECK(HeapSize(exec_heap, 0, a_grown) == grown_len);
    for (size_t i = 0; i < init_len; ++i) CHECK(a_grown[i] == pattern_a(i));
    for (size_t i = init_len; i < grown_len; ++i) CHECK(a_grown[i] == 0);
    for (size_t i = 0; i < b_len; ++i) CHECK(b[i] == pattern_b(i));

    MEMORY_BASIC_INFORMATION mbi_head, mbi_tail;
    CHECK(query_mbi(a_grown, &mbi_head) == 0);
    CHECK(mbi_head.Type == MEM_PRIVATE && mbi_head.State == MEM_COMMIT &&
          mbi_head.Protect == PAGE_EXECUTE_READWRITE);
    CHECK(query_mbi(a_grown + 0x4000, &mbi_tail) == 0);
    CHECK(mbi_tail.Type == MEM_PRIVATE && mbi_tail.State == MEM_COMMIT &&
          mbi_tail.Protect == PAGE_EXECUTE_READWRITE);

    /* Shrink and verify retained prefix data. */
    BYTE *a_shrunk = (BYTE *)HeapReAlloc(exec_heap, 0, a_grown, shrunk_len);
    CHECK(a_shrunk != NULL);
    CHECK(HeapSize(exec_heap, 0, a_shrunk) == shrunk_len);
    for (size_t i = 0; i < shrunk_len; ++i) CHECK(a_shrunk[i] == pattern_a(i));
    CHECK(query_mbi(a_shrunk, &mbi_exec) == 0);
    CHECK(mbi_exec.Type == MEM_PRIVATE && mbi_exec.State == MEM_COMMIT &&
          mbi_exec.Protect == PAGE_EXECUTE_READWRITE);

    /* Isolation against a normal private heap (PAGE_READWRITE). */
    HANDLE normal_heap = HeapCreate(0, 0, 0);
    CHECK(normal_heap != NULL && normal_heap != exec_heap && normal_heap != proc_heap);
    CHECK(scan_process_heaps(normal_heap, &total, &matches) == 0);
    CHECK(total == heaps_before + 2u && matches == 1u);

    const SIZE_T norm_len = 128;
    BYTE *norm = (BYTE *)HeapAlloc(normal_heap, HEAP_ZERO_MEMORY, norm_len);
    CHECK(norm != NULL && HeapSize(normal_heap, 0, norm) == norm_len);
    for (size_t i = 0; i < norm_len; ++i) norm[i] = pattern_norm(i);

    MEMORY_BASIC_INFORMATION mbi_norm;
    CHECK(query_mbi(norm, &mbi_norm) == 0);
    CHECK(mbi_norm.Type == MEM_PRIVATE && mbi_norm.State == MEM_COMMIT &&
          mbi_norm.Protect == PAGE_READWRITE);
    CHECK(mbi_norm.AllocationBase != mbi_exec.AllocationBase);

    CHECK(HeapSize(normal_heap, 0, a_shrunk) == (SIZE_T)-1);
    CHECK(HeapSize(exec_heap, 0, norm) == (SIZE_T)-1);
    CHECK(HeapSize(proc_heap, 0, a_shrunk) == (SIZE_T)-1);
    CHECK(!HeapValidate(normal_heap, 0, a_shrunk));
    CHECK(!HeapValidate(exec_heap, 0, norm));
    CHECK(!HeapFree(normal_heap, 0, a_shrunk));
    CHECK(!HeapFree(exec_heap, 0, norm));
    CHECK(!HeapFree(proc_heap, 0, a_shrunk));
    CHECK(HeapReAlloc(normal_heap, 0, a_shrunk, 64) == NULL);
    CHECK(HeapReAlloc(exec_heap, 0, norm, 64) == NULL);

    /* Cross-heap attempts leave both blocks intact. */
    CHECK(HeapSize(exec_heap, 0, a_shrunk) == shrunk_len);
    CHECK(HeapSize(normal_heap, 0, norm) == norm_len);
    for (size_t i = 0; i < shrunk_len; ++i) CHECK(a_shrunk[i] == pattern_a(i));
    for (size_t i = 0; i < norm_len; ++i) CHECK(norm[i] == pattern_norm(i));

    /* Destroying the ordinary private heap leaves the executable heap untouched. */
    CHECK(HeapDestroy(normal_heap));
    CHECK(scan_process_heaps(normal_heap, &total, &matches) == 0);
    CHECK(total == heaps_before + 1u && matches == 0u);
    CHECK(scan_process_heaps(exec_heap, &total, &matches) == 0);
    CHECK(matches == 1u);
    CHECK(HeapSize(exec_heap, 0, a_shrunk) == shrunk_len);
    for (size_t i = 0; i < shrunk_len; ++i) CHECK(a_shrunk[i] == pattern_a(i));
    for (size_t i = 0; i < b_len; ++i) CHECK(b[i] == pattern_b(i));

    /* Free allocated blocks and confirm reuse without destroying process-owned exec_heap. */
    CHECK(HeapFree(exec_heap, 0, a_shrunk));
    CHECK(HeapFree(exec_heap, 0, b));
    CHECK(HeapSize(exec_heap, 0, a_shrunk) == (SIZE_T)-1);
    CHECK(!HeapFree(exec_heap, 0, a_shrunk));

    BYTE *reuse = (BYTE *)HeapAlloc(exec_heap, HEAP_ZERO_MEMORY, 48);
    CHECK(reuse != NULL && HeapSize(exec_heap, 0, reuse) == 48);
    CHECK(query_mbi(reuse, &mbi_exec) == 0);
    CHECK(mbi_exec.Type == MEM_PRIVATE && mbi_exec.State == MEM_COMMIT &&
          mbi_exec.Protect == PAGE_EXECUTE_READWRITE);
    /* The translator must recognize the dynamic region, including a moved
       allocation. This x64 leaf returns the sum of its two DWORD arguments. */
    typedef DWORD (WINAPI *SumFn)(DWORD, DWORD);
    const BYTE sum[] = { 0x8b, 0xc1, 0x03, 0xc2, 0xc3 };
    memcpy(reuse, sum, sizeof(sum));
    CHECK(FlushInstructionCache(GetCurrentProcess(), reuse, sizeof(sum)));
    CHECK(((SumFn)(void *)reuse)(11, 31) == 42);
    BYTE *slots[63];
    for (int i = 0; i < 63; ++i) {
        slots[i] = HeapAlloc(exec_heap, 0, 16);
        CHECK(slots[i] != NULL);
    }
    CHECK(!HeapAlloc(exec_heap, 0, 16));
    CHECK(!HeapReAlloc(exec_heap, 0, reuse, grown_len));
    CHECK(HeapSize(exec_heap, 0, reuse) == 48 && ((SumFn)(void *)reuse)(7, 5) == 12);
    CHECK(HeapFree(exec_heap, 0, slots[62]));
    BYTE *moved = HeapReAlloc(exec_heap, 0, reuse, grown_len);
    CHECK(moved && moved != reuse);
    CHECK(FlushInstructionCache(GetCurrentProcess(), moved, sizeof(sum)));
    CHECK(((SumFn)(void *)moved)(15, 33) == 48);
    for (int i = 0; i < 62; ++i) CHECK(HeapFree(exec_heap, 0, slots[i]));
    CHECK(HeapFree(exec_heap, 0, moved));
    CHECK(get_exec_heap() == exec_heap);

    puts("PASS zero_heap646");
    return 0;
}
