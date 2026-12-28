
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <mmsystem.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL: %s (line %d, err=%lu)\n", (msg), __LINE__, (unsigned long)GetLastError()); \
        fflush(stderr); \
        ExitProcess(1); \
    } \
} while (0)

static void do_cpuid(uint32_t leaf, uint32_t sub, uint32_t out[4]) {
    uint32_t a = leaf, b = 0, c = sub, d = 0;
    __asm__ volatile ("cpuid" : "+a"(a), "=b"(b), "+c"(c), "=d"(d));
    out[0] = a;
    out[1] = b;
    out[2] = c;
    out[3] = d;
}

typedef struct {
    HANDLE ready_ev;
    HANDLE go_ev;
    volatile int observed_prios[3];
} PrioCtx;

static DWORD WINAPI prio_worker(LPVOID lp) {
    PrioCtx *ctx = (PrioCtx *)lp;
    ctx->observed_prios[0] = GetThreadPriority(GetCurrentThread());
    SetEvent(ctx->ready_ev);

    CHECK(WaitForSingleObject(ctx->go_ev, 5000) == WAIT_OBJECT_0, "worker wait step 1");
    ctx->observed_prios[1] = GetThreadPriority(GetCurrentThread());
    Sleep(1);
    SetEvent(ctx->ready_ev);

    CHECK(WaitForSingleObject(ctx->go_ev, 5000) == WAIT_OBJECT_0, "worker wait step 2");
    ctx->observed_prios[2] = GetThreadPriority(GetCurrentThread());
    SwitchToThread();
    SetEvent(ctx->ready_ev);
    return 0;
}

static DWORD WINAPI suspended_prio_worker(LPVOID lp) {
    volatile int *out = (volatile int *)lp;
    *out = GetThreadPriority(GetCurrentThread());
    return 0;
}

int main(void) {
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    DWORD n = si.dwNumberOfProcessors;
    CHECK(n >= 1 && n <= 64, "dwNumberOfProcessors in 1..=64");
    CHECK(GetActiveProcessorCount(0) == n, "GetActiveProcessorCount matches GetSystemInfo");
    CHECK(GetMaximumProcessorCount(0) == n, "GetMaximumProcessorCount matches GetSystemInfo");

    char env_buf[32] = {0};
    DWORD env_len = GetEnvironmentVariableA("NUMBER_OF_PROCESSORS", env_buf, sizeof(env_buf));
    CHECK(env_len > 0 && (DWORD)atoi(env_buf) == n, "NUMBER_OF_PROCESSORS matches GetSystemInfo");

    /* CPUID topology leaves must match Win32 sysinfo exactly. */
    uint32_t r0[4], r1[4], r4_0[4], r4_2[4], rb_0[4], rb_1[4], r1f_1[4], r88[4];
    do_cpuid(0, 0, r0);
    CHECK(r0[0] >= 0x1f, "CPUID max standard leaf >= 0x1f");
    do_cpuid(1, 0, r1);
    CHECK(((r1[1] >> 16) & 0xffu) == n, "CPUID leaf 1 EBX[23:16] == dwNumberOfProcessors");
    CHECK(((r1[3] >> 28) & 1u) == (n > 1 ? 1u : 0u), "CPUID leaf 1 HTT matches n > 1");

    do_cpuid(4, 0, r4_0);
    CHECK((((r4_0[0] >> 26) & 0x3fu) + 1u) == n, "CPUID leaf 4.0 max cores == dwNumberOfProcessors");
    uint32_t cpuid_l1d = (((r4_0[1] >> 22) & 0x3ffu) + 1u) * ((r4_0[1] & 0xfffu) + 1u) * (r4_0[2] + 1u);
    do_cpuid(4, 2, r4_2);
    uint32_t cpuid_l2 = (((r4_2[1] >> 22) & 0x3ffu) + 1u) * ((r4_2[1] & 0xfffu) + 1u) * (r4_2[2] + 1u);

    do_cpuid(0xb, 0, rb_0);
    CHECK(rb_0[1] == 1u, "CPUID leaf 0xb.0 SMT count == 1 (no SMT)");
    do_cpuid(0xb, 1, rb_1);
    CHECK(rb_1[1] == n, "CPUID leaf 0xb.1 logical count == dwNumberOfProcessors");
    do_cpuid(0x1f, 1, r1f_1);
    CHECK(r1f_1[1] == n, "CPUID leaf 0x1f.1 logical count == dwNumberOfProcessors");

    do_cpuid(0x80000008u, 0, r88);
    CHECK(((r88[2] & 0xffu) + 1u) == n, "CPUID leaf 0x80000008 ECX[7:0]+1 == dwNumberOfProcessors");

    /* GetLogicalProcessorInformationEx(RelationProcessorCore, RelationGroup, RelationCache). */
    DWORD len = 0;
    CHECK(!GetLogicalProcessorInformationEx(RelationProcessorCore, NULL, &len) &&
          GetLastError() == ERROR_INSUFFICIENT_BUFFER, "LPI core size query");
    BYTE *buf = (BYTE *)malloc(len);
    CHECK(buf && GetLogicalProcessorInformationEx(RelationProcessorCore, (void *)buf, &len), "LPI core fetch");
    DWORD core_count = 0;
    ULONG_PTR mask_accum = 0;
    for (DWORD pos = 0; pos < len;) {
        PSYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX rec = (PSYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX)(buf + pos);
        CHECK(rec->Relationship == RelationProcessorCore && rec->Size >= 48, "valid core record");
        CHECK(rec->Processor.GroupCount == 1, "single group");
        ULONG_PTR m = rec->Processor.GroupMask[0].Mask;
        CHECK(m != 0 && (mask_accum & m) == 0, "unique core mask");
        mask_accum |= m;
        core_count++;
        pos += rec->Size;
    }
    free(buf);
    CHECK(core_count == n, "LPI RelationProcessorCore count == dwNumberOfProcessors");
    CHECK(mask_accum == si.dwActiveProcessorMask, "LPI mask == dwActiveProcessorMask");

    len = 0;
    CHECK(!GetLogicalProcessorInformationEx(RelationCache, NULL, &len) &&
          GetLastError() == ERROR_INSUFFICIENT_BUFFER, "LPI cache size query");
    buf = (BYTE *)malloc(len);
    CHECK(buf && GetLogicalProcessorInformationEx(RelationCache, (void *)buf, &len), "LPI cache fetch");
    uint32_t lpi_l1d = 0, lpi_l2 = 0;
    for (DWORD pos = 0; pos < len;) {
        PSYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX rec = (PSYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX)(buf + pos);
        if (rec->Cache.Level == 1 && rec->Cache.Type == CacheData && lpi_l1d == 0) {
            lpi_l1d = rec->Cache.CacheSize;
        } else if (rec->Cache.Level == 2) {
            lpi_l2 = rec->Cache.CacheSize;
        }
        pos += rec->Size;
    }
    free(buf);
    CHECK(lpi_l1d == cpuid_l1d, "LPI L1d size == CPUID leaf 4.0 L1d size");
    CHECK(lpi_l2 == cpuid_l2, "LPI L2 size == CPUID leaf 4.2 L2 size");
    printf("CORPUS_CPU: count=%lu\n", (unsigned long)n);
    printf("CORPUS_CPU: cpuid_vs_lpi_exact ok\n");

    /* Cross-thread SetThreadPriority (lower, raise, and CREATE_SUSPENDED pre-resume). */
    PrioCtx ctx;
    ctx.ready_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    ctx.go_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    ctx.observed_prios[0] = ctx.observed_prios[1] = ctx.observed_prios[2] = 99;
    HANDLE wt = CreateThread(NULL, 0, prio_worker, &ctx, 0, NULL);
    CHECK(wt != NULL, "CreateThread prio_worker");
    CHECK(WaitForSingleObject(ctx.ready_ev, 5000) == WAIT_OBJECT_0, "worker ready 0");
    CHECK(ctx.observed_prios[0] == THREAD_PRIORITY_NORMAL, "initial priority NORMAL");

    CHECK(SetThreadPriority(wt, THREAD_PRIORITY_LOWEST), "cross-thread SetThreadPriority LOWEST");
    CHECK(GetThreadPriority(wt) == THREAD_PRIORITY_LOWEST, "GetThreadPriority LOWEST");
    CHECK(SetEvent(ctx.go_ev), "release worker step 1");
    CHECK(WaitForSingleObject(ctx.ready_ev, 5000) == WAIT_OBJECT_0, "worker ready 1");
    CHECK(ctx.observed_prios[1] == THREAD_PRIORITY_LOWEST, "worker observed LOWEST");

    CHECK(SetThreadPriority(wt, THREAD_PRIORITY_HIGHEST), "cross-thread SetThreadPriority HIGHEST");
    CHECK(GetThreadPriority(wt) == THREAD_PRIORITY_HIGHEST, "GetThreadPriority HIGHEST");
    CHECK(SetEvent(ctx.go_ev), "release worker step 2");
    CHECK(WaitForSingleObject(ctx.ready_ev, 5000) == WAIT_OBJECT_0, "worker ready 2");
    CHECK(ctx.observed_prios[2] == THREAD_PRIORITY_HIGHEST, "worker observed HIGHEST");

    CHECK(WaitForSingleObject(wt, 5000) == WAIT_OBJECT_0, "join prio_worker");
    CloseHandle(wt);
    CloseHandle(ctx.ready_ev);
    CloseHandle(ctx.go_ev);

    volatile int sus_prio = 99;
    HANDLE st = CreateThread(NULL, 0, suspended_prio_worker, (LPVOID)&sus_prio, CREATE_SUSPENDED, NULL);
    CHECK(st != NULL, "CreateThread CREATE_SUSPENDED");
    CHECK(SetThreadPriority(st, THREAD_PRIORITY_ABOVE_NORMAL), "SetThreadPriority before resume");
    CHECK(ResumeThread(st) == 1, "ResumeThread");
    CHECK(WaitForSingleObject(st, 5000) == WAIT_OBJECT_0, "join suspended_prio_worker");
    CHECK(sus_prio == THREAD_PRIORITY_ABOVE_NORMAL, "suspended worker observed ABOVE_NORMAL");
    CloseHandle(st);
    printf("CORPUS_CPU: cross_thread_priority ok\n");

    /* timeBeginPeriod / timeEndPeriod + precise short Sleep(1). */
    CHECK(timeBeginPeriod(0) != TIMERR_NOERROR, "timeBeginPeriod(0) fails");
    CHECK(timeEndPeriod(1) != TIMERR_NOERROR, "unmatched timeEndPeriod(1) fails");
    CHECK(timeBeginPeriod(1) == TIMERR_NOERROR, "timeBeginPeriod(1)");
    LARGE_INTEGER freq, t0, t1;
    CHECK(QueryPerformanceFrequency(&freq) && QueryPerformanceCounter(&t0), "QPC before Sleep(1)");
    Sleep(1);
    CHECK(QueryPerformanceCounter(&t1), "QPC after Sleep(1)");
    CHECK(t1.QuadPart > t0.QuadPart, "QPC advanced across Sleep(1)");
    CHECK(timeEndPeriod(1) == TIMERR_NOERROR, "timeEndPeriod(1)");
    CHECK(timeEndPeriod(1) != TIMERR_NOERROR, "double timeEndPeriod(1) fails");
    printf("CORPUS_CPU: time_begin_period ok\n");

    printf("CORPUS_CPU: PASS ALL\n");
    fflush(stdout);
    return 0;
}
