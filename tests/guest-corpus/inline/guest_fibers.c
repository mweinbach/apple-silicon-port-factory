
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

static LPVOID g_main_fiber = NULL;
static LPVOID g_fiber_a = NULL;
static LPVOID g_fiber_b = NULL;
static DWORD g_fls_slot = FLS_OUT_OF_INDEXES;
static volatile LONG g_fls_deleted = 0;
static int g_trace[12];
static int g_trace_len = 0;

static void WINAPI fiber_fls_cb(PVOID p) {
    InterlockedAdd(&g_fls_deleted, (LONG)(uintptr_t)p);
}

static void WINAPI fiber_a_proc(LPVOID param) {
    CHECK((uintptr_t)param == 0xA001u, "fiber A param");
    CHECK((uintptr_t)GetFiberData() == 0xA001u, "fiber A GetFiberData");
    CHECK(GetCurrentFiber() == g_fiber_a, "fiber A GetCurrentFiber");
    CHECK(FlsGetValue(g_fls_slot) == NULL, "fiber A starts with NULL FLS");
    CHECK(FlsSetValue(g_fls_slot, (PVOID)(uintptr_t)10u), "fiber A FlsSetValue");

    int local_acc = 100;
    g_trace[g_trace_len++] = 1;
    SwitchToFiber(g_fiber_b);

    /* Resumed from fiber B */
    CHECK(local_acc == 100, "fiber A stack preserved");
    CHECK((uintptr_t)FlsGetValue(g_fls_slot) == 10u, "fiber A FLS preserved across switch");
    local_acc += 23;
    g_trace[g_trace_len++] = 3;
    SwitchToFiber(g_fiber_b);

    CHECK(local_acc == 123, "fiber A stack preserved round 2");
    g_trace[g_trace_len++] = 5;
    SwitchToFiber(g_main_fiber);
}

static void WINAPI fiber_b_proc(LPVOID param) {
    CHECK((uintptr_t)param == 0xB002u, "fiber B param");
    CHECK((uintptr_t)GetFiberData() == 0xB002u, "fiber B GetFiberData");
    CHECK(GetCurrentFiber() == g_fiber_b, "fiber B GetCurrentFiber");
    CHECK(FlsGetValue(g_fls_slot) == NULL, "fiber B FLS isolated from fiber A");
    CHECK(FlsSetValue(g_fls_slot, (PVOID)(uintptr_t)20u), "fiber B FlsSetValue");

    int local_b = 777;
    g_trace[g_trace_len++] = 2;
    SwitchToFiber(g_fiber_a);

    CHECK(local_b == 777, "fiber B stack preserved");
    CHECK((uintptr_t)FlsGetValue(g_fls_slot) == 20u, "fiber B FLS preserved");
    g_trace[g_trace_len++] = 4;
    SwitchToFiber(g_fiber_a);
}

int main(void) {
    CHECK(!IsThreadAFiber(), "not a fiber initially");
    g_fls_slot = FlsAlloc(fiber_fls_cb);
    CHECK(g_fls_slot != FLS_OUT_OF_INDEXES, "FlsAlloc");
    CHECK(FlsSetValue(g_fls_slot, (PVOID)(uintptr_t)5u), "main FLS set");

    g_main_fiber = ConvertThreadToFiber((LPVOID)(uintptr_t)0xCAFEu);
    CHECK(g_main_fiber != NULL, "ConvertThreadToFiber");
    CHECK(IsThreadAFiber(), "IsThreadAFiber == TRUE");
    CHECK(GetCurrentFiber() == g_main_fiber, "GetCurrentFiber == main");
    CHECK((uintptr_t)GetFiberData() == 0xCAFEu, "GetFiberData == 0xCAFE");
    printf("CORPUS_FIBERS: convert_and_data ok\n");

    g_fiber_a = CreateFiber(0, fiber_a_proc, (LPVOID)(uintptr_t)0xA001u);
    g_fiber_b = CreateFiber(0, fiber_b_proc, (LPVOID)(uintptr_t)0xB002u);
    CHECK(g_fiber_a && g_fiber_b, "CreateFiber A & B");

    SwitchToFiber(g_fiber_a);
    CHECK(GetCurrentFiber() == g_main_fiber, "back on main fiber");
    CHECK((uintptr_t)FlsGetValue(g_fls_slot) == 5u, "main FLS intact after fiber switches");
    CHECK(g_trace_len == 5 && g_trace[0] == 1 && g_trace[1] == 2 && g_trace[2] == 3 &&
          g_trace[3] == 4 && g_trace[4] == 5, "exact fiber ping-pong sequence 1,2,3,4,5");
    printf("CORPUS_FIBERS: ping_pong_and_fls ok\n");

    DeleteFiber(g_fiber_a);
    DeleteFiber(g_fiber_b);
    CHECK(g_fls_deleted == 30, "DeleteFiber fired FLS callbacks for fibers A (10) + B (20)");
    CHECK(ConvertFiberToThread(), "ConvertFiberToThread");
    CHECK(!IsThreadAFiber(), "IsThreadAFiber == FALSE after ConvertFiberToThread");
    CHECK(FlsFree(g_fls_slot), "FlsFree");
    CHECK(g_fls_deleted == 35, "FlsFree fired callback for main (5)");
    printf("CORPUS_FIBERS: delete_and_unconvert ok\n");
    printf("CORPUS_FIBERS: PASS ALL\n");
    fflush(stdout);
    return 0;
}
