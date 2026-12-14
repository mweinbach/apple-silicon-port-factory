// Verified Win64 dynamic guest test for win32u!NtUserGetPointerFrameTimes
// backed by win32u/ndu207.rs and real QPC measurements in user32/input/touch.
//
// Exercises:
//   - Builtin win32u.dll + user32.dll resolution (named NtUserGetPointerFrameTimes)
//   - Genuine touch injection (InjectTouchInput, 2-contact multi-touch frame),
//     synthetic pen injection (CreateSyntheticPointerDevice + NtUserInjectPointerInput),
//     and monotonic QPC ordering across InputProcessorStartQPC (+0x18),
//     GenerateMessagesQPC (+0x30), and AppInputRetrieveQPC (+0x38)
//   - Exact 144-byte (0x90) TELEMETRY_POINTER_FRAME_TIMES layout with all
//     unsupported/non-VAIL fields (+0x00, +0x08, +0x10, +0x20, +0x28,
//     +0x40..+0x8f) honestly zeroed
//   - Shared frame timestamps across sibling contacts, AppInputRetrieveQPC
//     advancement on second-contact retrieval, SkipPointerFrameMessages retention,
//     monotonic advancement across sequential DOWN -> UPDATE -> UP frames,
//     and LastError preservation on success
//   - WM_NCHITTEST callback delay (proving GenerateMessagesQPC > InputProcessorStartQPC
//     across a real guest callback) and re-entrant DestroyWindow inside WM_NCHITTEST
//     (proving callback revalidation rejects injection with no stale frame exposed)
//   - Checked 4-byte-aligned (non-8-byte-aligned) output buffer with sentinel bytes
//   - Upfront parameter validation (pointerId 0 / 1 / >0xffff, historyCount 0 / 101,
//     NULL buffer -> ERROR_INVALID_PARAMETER before ProbeForWrite)
//   - ProbeForWrite(..., 4) checks: +1/+2/+3 misalignment, PAGE_READONLY,
//     PAGE_NOACCESS, 0x4000 RW->NOACCESS straddle, exact-fit before guard page,
//     multi-entry straddle, and unknown valid u16 ID + RO -> ERROR_NOACCESS
//   - historyCount > available (1), unknown ID on writable buffer, non-pointer
//     message clearing active frame, cross-thread rejection, and DestroyWindow
//     live-ownership invalidation -> ERROR_INVALID_PARAMETER with buffer untouched
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif

#ifndef SM_XVIRTUALSCREEN
#define SM_XVIRTUALSCREEN 76
#endif
#ifndef SM_YVIRTUALSCREEN
#define SM_YVIRTUALSCREEN 77
#endif

#define NDU_FRAME_TIMES_SIZE        144u
#define NDU_MAX_HISTORY_COUNT       100u
#define NDU_GUARD_STRIDE            0x4000u

#define NDU_OFF_INPUT_START_QPC     0x18u
#define NDU_OFF_GEN_MSGS_QPC        0x30u
#define NDU_OFF_APP_RETRIEVE_QPC    0x38u

#define NDU_PT_TOUCH                2u
#define NDU_PT_PEN                  3u
#define NDU_FEEDBACK_NONE           3u

#define NDU_TOUCH_INFO_SIZE         144u
#define NDU_PTI_SIZE                152u

#define NDU_WM_NCHITTEST            0x0084u
#define NDU_WM_POINTERUPDATE        0x0245u
#define NDU_WM_POINTERDOWN          0x0246u
#define NDU_WM_POINTERUP            0x0247u
#define NDU_WM_POINTERENTER         0x0249u
#define NDU_WM_POINTERLEAVE         0x024Au
#define NDU_WM_USER_PING            0x0417u

typedef BOOL    (WINAPI *GetPtrFrameTimesFn)(UINT32, UINT32, void *);
typedef BOOL    (WINAPI *InjectPtrInputFn)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *RemoveInjDevFn)(HANDLE);

typedef ATOM    (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *PeekMsgWFn)(LPMSG, HWND, UINT, UINT, UINT);
typedef BOOL    (WINAPI *PostMsgWFn)(HWND, UINT, WPARAM, LPARAM);
typedef int     (WINAPI *GetSysMetricsFn)(int);
typedef BOOL    (WINAPI *InitTouchInjFn)(UINT32, DWORD);
typedef BOOL    (WINAPI *InjectTouchFn)(UINT32, const void *);
typedef HANDLE  (WINAPI *CreateSynthPtrDevFn)(UINT32, UINT32, DWORD);
typedef BOOL    (WINAPI *GetPtrTouchInfoFn)(UINT32, void *);
typedef BOOL    (WINAPI *GetPtrPenInfoFn)(UINT32, void *);
typedef BOOL    (WINAPI *SkipPtrFrameFn)(UINT32);

static DefWinProcWFn g_def_proc = NULL;
static DestroyWinFn  g_destroy_win = NULL;
static volatile LONG g_nchittest_mode = 0; // 0 = normal, 1 = delay QPC, 2 = destroy hwnd
static volatile LONG g_nchittest_hits = 0;

static uint64_t qpc_now(void) {
    LARGE_INTEGER li;
    li.QuadPart = 0;
    QueryPerformanceCounter(&li);
    return (uint64_t)li.QuadPart;
}

static uint64_t spin_qpc_advance(uint64_t from) {
    uint64_t now = qpc_now();
    for (int i = 0; i < 200000 && now <= from; ++i) {
        now = qpc_now();
    }
    return now;
}

static LRESULT CALLBACK ndu207_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == NDU_WM_NCHITTEST) {
        InterlockedIncrement(&g_nchittest_hits);
        LONG mode = InterlockedCompareExchange(&g_nchittest_mode, 0, 0);
        if (mode == 1) {
            uint64_t start = qpc_now();
            (void)spin_qpc_advance(start);
            return 1; // HTCLIENT
        }
        if (mode == 2) {
            InterlockedExchange(&g_nchittest_mode, 0);
            g_destroy_win(hwnd);
            return 1; // HTCLIENT
        }
    }
    return g_def_proc(hwnd, msg, wp, lp);
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void build_touch_info(
    unsigned char out[NDU_TOUCH_INFO_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags
) {
    memset(out, 0, NDU_TOUCH_INFO_SIZE);
    wr_u32(out, 0, NDU_PT_TOUCH);
    wr_u32(out, 4, id);
    wr_u32(out, 12, flags);
    wr_i32(out, 32, x);
    wr_i32(out, 36, y);
    wr_u32(out, 100, 7u);
    wr_i32(out, 104, x - 2);
    wr_i32(out, 108, y - 2);
    wr_i32(out, 112, x + 2);
    wr_i32(out, 116, y + 2);
    wr_u32(out, 136, 90u);
    wr_u32(out, 140, 512u);
}

static void build_pen_pti(
    unsigned char out[NDU_PTI_SIZE],
    int32_t x,
    int32_t y,
    uint32_t flags,
    uint32_t pressure
) {
    memset(out, 0, NDU_PTI_SIZE);
    wr_u32(out, 0, NDU_PT_PEN);
    wr_u32(out, 8, NDU_PT_PEN);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 108, 1u);
    wr_u32(out, 112, pressure);
}

static int check_unsupported_fields_zero(const unsigned char rec[NDU_FRAME_TIMES_SIZE]) {
    const size_t zero_offs[] = { 0x00u, 0x08u, 0x10u, 0x20u, 0x28u };
    for (size_t i = 0; i < sizeof(zero_offs) / sizeof(zero_offs[0]); ++i) {
        if (rd_u64(rec, zero_offs[i]) != 0u) {
            return 0;
        }
    }
    for (size_t off = 0x40u; off < NDU_FRAME_TIMES_SIZE; off += 8u) {
        if (rd_u64(rec, off) != 0u) {
            return 0;
        }
    }
    return 1;
}

typedef struct _ForeignQueryArgs {
    GetPtrFrameTimesFn fn;
    UINT32 pointer_id;
    BOOL ok;
    DWORD err;
    unsigned char canary_byte;
} ForeignQueryArgs;

static DWORD WINAPI foreign_thread_proc(LPVOID param) {
    ForeignQueryArgs *args = (ForeignQueryArgs *)param;
    unsigned char buf[NDU_FRAME_TIMES_SIZE];
    memset(buf, 0x61, sizeof(buf));
    SetLastError(0u);
    args->ok = args->fn(args->pointer_id, 1u, buf);
    args->err = GetLastError();
    args->canary_byte = buf[NDU_OFF_INPUT_START_QPC];
    return 0u;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u && u32 && is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserGetPointerFrameTimes, GetPtrFrameTimesFn);
    CHECK(!NtUserGetPointerFrameTimes(0, 1, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    BIND(w32u, NtUserInjectPointerInput, InjectPtrInputFn);
    BIND(w32u, NtUserRemoveInjectionDevice, RemoveInjDevFn);

    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, PeekMessageW, PeekMsgWFn);
    BIND(u32, PostMessageW, PostMsgWFn);
    BIND(u32, GetSystemMetrics, GetSysMetricsFn);
    BIND(u32, InitializeTouchInjection, InitTouchInjFn);
    BIND(u32, InjectTouchInput, InjectTouchFn);
    BIND(u32, CreateSyntheticPointerDevice, CreateSynthPtrDevFn);
    BIND(u32, GetPointerTouchInfo, GetPtrTouchInfoFn);
    BIND(u32, GetPointerPenInfo, GetPtrPenInfoFn);
    BIND(w32u, NtUserDiscardPointerFrameMessages, SkipPtrFrameFn);

    g_def_proc = DefWindowProcW;
    g_destroy_win = DestroyWindow;

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = ndu207_wndproc;
    wc.lpszClassName = L"ZeroNdu207Window";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND hwnd = CreateWindowExW(
        0u,
        wc.lpszClassName,
        L"ndu207",
        WS_POPUP | WS_VISIBLE,
        24,
        24,
        280,
        220,
        NULL,
        NULL,
        NULL,
        NULL
    );
    CHECK(hwnd != NULL);

    CHECK(InitializeTouchInjection(4u, NDU_FEEDBACK_NONE));

    // Before any pointer frame is retrieved, NtUserGetPointerFrameTimes fails cleanly.
    {
        uint64_t pre_buf[NDU_FRAME_TIMES_SIZE / 8u];
        memset(pre_buf, 0x5A, sizeof(pre_buf));
        SetLastError(0u);
        CHECK(!NtUserGetPointerFrameTimes(2u, 1u, pre_buf));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        const unsigned char *bytes = (const unsigned char *)pre_buf;
        for (size_t i = 0; i < NDU_FRAME_TIMES_SIZE; ++i) {
            CHECK(bytes[i] == 0x5Au);
        }
    }

    // 1. Live 2-contact touch frame with WM_NCHITTEST delay callback:
    //    proves InputProcessorStartQPC < GenerateMessagesQPC < AppInputRetrieveQPC,
    //    exact 144-byte layout, 4-byte-aligned (non-8-byte) write, sibling contact
    //    sharing, SkipPointerFrameMessages retention, and sequential frame advance.
    {
        unsigned char down[NDU_TOUCH_INFO_SIZE * 2u];
        build_touch_info(down, 1u, 80, 90, 0x10006u);
        build_touch_info(down + NDU_TOUCH_INFO_SIZE, 2u, 140, 110, 0x10006u);

        InterlockedExchange(&g_nchittest_hits, 0);
        InterlockedExchange(&g_nchittest_mode, 1);
        uint64_t t_before_inject = qpc_now();
        CHECK(InjectTouchInput(2u, down));
        uint64_t t_after_inject = qpc_now();
        InterlockedExchange(&g_nchittest_mode, 0);
        CHECK(InterlockedCompareExchange(&g_nchittest_hits, 0, 0) >= 2);

        uint64_t t_before_peek1 = spin_qpc_advance(t_after_inject);
        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(PeekMessageW(&msg, hwnd, NDU_WM_POINTERENTER, NDU_WM_POINTERENTER, PM_REMOVE));
        CHECK(PeekMessageW(&msg, hwnd, NDU_WM_POINTERDOWN, NDU_WM_POINTERDOWN, PM_REMOVE));
        UINT32 pid1 = (UINT32)(msg.wParam & 0xFFFFu);
        CHECK(pid1 >= 2u && pid1 <= 0xFFFFu);

        // Verify GetPointerTouchInfo agrees on the live contact.
        unsigned char ti[NDU_TOUCH_INFO_SIZE];
        memset(ti, 0, sizeof(ti));
        CHECK(GetPointerTouchInfo(pid1, ti));

        // 4-byte-aligned (not 8-byte-aligned) output buffer with leading/trailing sentinels.
        uint64_t raw_storage[(NDU_FRAME_TIMES_SIZE / 8u) + 2u];
        unsigned char *raw_bytes = (unsigned char *)raw_storage;
        memset(raw_bytes, 0xCC, sizeof(raw_storage));
        unsigned char *out4 = raw_bytes + 4u;
        CHECK((((uintptr_t)out4) & 3u) == 0u && (((uintptr_t)out4) & 7u) == 4u);

        SetLastError(0x13572468u);
        CHECK(NtUserGetPointerFrameTimes(pid1, 1u, out4));
        CHECK(GetLastError() == 0x13572468u);
        for (size_t i = 0; i < 4u; ++i) {
            CHECK(raw_bytes[i] == 0xCCu);
            CHECK(out4[NDU_FRAME_TIMES_SIZE + i] == 0xCCu);
        }
        CHECK(check_unsupported_fields_zero(out4));

        uint64_t start1 = rd_u64(out4, NDU_OFF_INPUT_START_QPC);
        uint64_t gen1   = rd_u64(out4, NDU_OFF_GEN_MSGS_QPC);
        uint64_t app1   = rd_u64(out4, NDU_OFF_APP_RETRIEVE_QPC);
        CHECK(start1 >= t_before_inject);
        CHECK(gen1 > start1); // WM_NCHITTEST delay spun QPC between start and commit
        CHECK(gen1 <= t_after_inject);
        CHECK(app1 >= t_before_peek1 && app1 > gen1);

        // Retrieve contact 2 after QPC advances: shared frame start/gen, newer app retrieve.
        (void)spin_qpc_advance(app1);
        CHECK(PeekMessageW(&msg, hwnd, NDU_WM_POINTERENTER, NDU_WM_POINTERENTER, PM_REMOVE));
        CHECK(PeekMessageW(&msg, hwnd, NDU_WM_POINTERDOWN, NDU_WM_POINTERDOWN, PM_REMOVE));
        UINT32 pid2 = (UINT32)(msg.wParam & 0xFFFFu);
        CHECK(pid2 >= 2u && pid2 != pid1);

        uint64_t rec2_q[NDU_FRAME_TIMES_SIZE / 8u];
        unsigned char *rec2 = (unsigned char *)rec2_q;
        memset(rec2, 0xAA, NDU_FRAME_TIMES_SIZE);
        CHECK(NtUserGetPointerFrameTimes(pid2, 1u, rec2));
        CHECK(check_unsupported_fields_zero(rec2));
        CHECK(rd_u64(rec2, NDU_OFF_INPUT_START_QPC) == start1);
        CHECK(rd_u64(rec2, NDU_OFF_GEN_MSGS_QPC) == gen1);
        uint64_t app2 = rd_u64(rec2, NDU_OFF_APP_RETRIEVE_QPC);
        CHECK(app2 > app1);

        // SkipPointerFrameMessages retains current frame; sibling pid1 still readable.
        CHECK(NtUserDiscardPointerFrameMessages(pid2));
        uint64_t sib_q[NDU_FRAME_TIMES_SIZE / 8u];
        unsigned char *sib = (unsigned char *)sib_q;
        CHECK(NtUserGetPointerFrameTimes(pid1, 1u, sib));
        CHECK(memcmp(sib, rec2, NDU_FRAME_TIMES_SIZE) == 0);

        // Sequential UPDATE frame produces strictly later measured timestamps.
        (void)spin_qpc_advance(app2);
        unsigned char upd[NDU_TOUCH_INFO_SIZE * 2u];
        build_touch_info(upd, 1u, 85, 95, 0x20006u);
        build_touch_info(upd + NDU_TOUCH_INFO_SIZE, 2u, 145, 115, 0x20006u);
        CHECK(InjectTouchInput(2u, upd));
        CHECK(PeekMessageW(&msg, hwnd, NDU_WM_POINTERUPDATE, NDU_WM_POINTERUPDATE, PM_REMOVE));
        uint64_t upd_q[NDU_FRAME_TIMES_SIZE / 8u];
        unsigned char *rec_upd = (unsigned char *)upd_q;
        CHECK(NtUserGetPointerFrameTimes(pid1, 1u, rec_upd));
        CHECK(check_unsupported_fields_zero(rec_upd));
        uint64_t start_upd = rd_u64(rec_upd, NDU_OFF_INPUT_START_QPC);
        uint64_t gen_upd   = rd_u64(rec_upd, NDU_OFF_GEN_MSGS_QPC);
        uint64_t app_upd   = rd_u64(rec_upd, NDU_OFF_APP_RETRIEVE_QPC);
        CHECK(start_upd > gen1 && gen_upd >= start_upd && app_upd >= gen_upd);

        // Release contacts cleanly.
        unsigned char up[NDU_TOUCH_INFO_SIZE * 2u];
        build_touch_info(up, 1u, 85, 95, 0x40000u);
        build_touch_info(up + NDU_TOUCH_INFO_SIZE, 2u, 145, 115, 0x40000u);
        CHECK(InjectTouchInput(2u, up));
        while (PeekMessageW(&msg, hwnd, NDU_WM_POINTERUPDATE, NDU_WM_POINTERLEAVE, PM_REMOVE)) {}
    }

    // 2. Synthetic pen device (CreateSyntheticPointerDevice + NtUserInjectPointerInput).
    {
        int vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        int vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        HANDLE pdev = CreateSyntheticPointerDevice(NDU_PT_PEN, 1u, NDU_FEEDBACK_NONE);
        CHECK(pdev != NULL);

        unsigned char pti[NDU_PTI_SIZE];
        build_pen_pti(pti, 100 - vx, 100 - vy, 0x10006u, 768u);
        uint64_t t_pen = qpc_now();
        CHECK(NtUserInjectPointerInput(pdev, pti, 1u));

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(PeekMessageW(&msg, hwnd, NDU_WM_POINTERENTER, NDU_WM_POINTERENTER, PM_REMOVE));
        CHECK(PeekMessageW(&msg, hwnd, NDU_WM_POINTERDOWN, NDU_WM_POINTERDOWN, PM_REMOVE));
        UINT32 ppid = (UINT32)(msg.wParam & 0xFFFFu);
        unsigned char pen_info[120];
        memset(pen_info, 0, sizeof(pen_info));
        CHECK(GetPointerPenInfo(ppid, pen_info));

        uint64_t pen_q[NDU_FRAME_TIMES_SIZE / 8u];
        unsigned char *pen_rec = (unsigned char *)pen_q;
        CHECK(NtUserGetPointerFrameTimes(ppid, 1u, pen_rec));
        CHECK(check_unsupported_fields_zero(pen_rec));
        uint64_t ps = rd_u64(pen_rec, NDU_OFF_INPUT_START_QPC);
        uint64_t pg = rd_u64(pen_rec, NDU_OFF_GEN_MSGS_QPC);
        uint64_t pa = rd_u64(pen_rec, NDU_OFF_APP_RETRIEVE_QPC);
        CHECK(ps >= t_pen && pg >= ps && pa >= pg);

        build_pen_pti(pti, 100 - vx, 100 - vy, 0x40000u, 0u);
        CHECK(NtUserInjectPointerInput(pdev, pti, 1u));
        while (PeekMessageW(&msg, hwnd, NDU_WM_POINTERUPDATE, NDU_WM_POINTERLEAVE, PM_REMOVE)) {}
        CHECK(NtUserRemoveInjectionDevice(pdev));
    }

    // 3. Negative parameter, alignment, guard-page, history-bound, cross-thread,
    //    non-pointer-clear, and live-ownership invalidation checks.
    {
        unsigned char down[NDU_TOUCH_INFO_SIZE];
        build_touch_info(down, 1u, 90, 90, 0x10006u);
        CHECK(InjectTouchInput(1u, down));

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(PeekMessageW(&msg, hwnd, NDU_WM_POINTERENTER, NDU_WM_POINTERENTER, PM_REMOVE));
        CHECK(PeekMessageW(&msg, hwnd, NDU_WM_POINTERDOWN, NDU_WM_POINTERDOWN, PM_REMOVE));
        UINT32 pid = (UINT32)(msg.wParam & 0xFFFFu);

        // Parameter validation before ProbeForWrite (even with bogus misaligned ptr 0x1).
        void *bogus = (void *)(uintptr_t)1u;
        CHECK(!NtUserGetPointerFrameTimes(0u, 1u, bogus));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!NtUserGetPointerFrameTimes(1u, 1u, bogus));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!NtUserGetPointerFrameTimes(0x00010000u | pid, 1u, bogus));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!NtUserGetPointerFrameTimes(pid, 0u, bogus));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!NtUserGetPointerFrameTimes(pid, NDU_MAX_HISTORY_COUNT + 1u, bogus));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!NtUserGetPointerFrameTimes(pid, 1u, NULL));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        // Misaligned (+1, +2, +3) fails ProbeForWrite(..., 4) with ERROR_NOACCESS.
        uint64_t mis_q[(NDU_FRAME_TIMES_SIZE / 8u) + 2u];
        unsigned char *mis = (unsigned char *)mis_q;
        memset(mis, 0x99, sizeof(mis_q));
        for (size_t off = 1u; off <= 3u; ++off) {
            CHECK(!NtUserGetPointerFrameTimes(pid, 1u, mis + off));
            CHECK(GetLastError() == ERROR_NOACCESS);
        }
        for (size_t i = 0; i < sizeof(mis_q); ++i) {
            CHECK(mis[i] == 0x99u);
        }

        // VirtualAlloc RO + RW/NOACCESS guard pair (0x4000 stride).
        unsigned char *ro_page = (unsigned char *)VirtualAlloc(
            NULL, NDU_GUARD_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
        );
        unsigned char *pair = (unsigned char *)VirtualAlloc(
            NULL, NDU_GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
        );
        CHECK(ro_page != NULL && pair != NULL);
        DWORD old_prot = 0u;
        CHECK(VirtualProtect(ro_page, NDU_GUARD_STRIDE, PAGE_READONLY, &old_prot));
        unsigned char *guard_page = pair + NDU_GUARD_STRIDE;
        CHECK(VirtualProtect(guard_page, NDU_GUARD_STRIDE, PAGE_NOACCESS, &old_prot));

        CHECK(!NtUserGetPointerFrameTimes(pid, 1u, ro_page));
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(!NtUserGetPointerFrameTimes(pid, 1u, guard_page));
        CHECK(GetLastError() == ERROR_NOACCESS);

        // ProbeForWrite runs before pointer lookup: unknown valid u16 ID + RO -> ERROR_NOACCESS.
        CHECK(!NtUserGetPointerFrameTimes(0x2345u, 1u, ro_page));
        CHECK(GetLastError() == ERROR_NOACCESS);

        // 4-byte-aligned straddle into PAGE_NOACCESS fails with ERROR_NOACCESS, untouched.
        unsigned char *straddle = guard_page - (NDU_FRAME_TIMES_SIZE - 4u);
        memset(straddle, 0xAB, NDU_FRAME_TIMES_SIZE - 4u);
        CHECK(!NtUserGetPointerFrameTimes(pid, 1u, straddle));
        CHECK(GetLastError() == ERROR_NOACCESS);
        for (size_t i = 0; i < NDU_FRAME_TIMES_SIZE - 4u; ++i) {
            CHECK(straddle[i] == 0xABu);
        }

        // Exact fit at guard_page - 144 succeeds for historyCount == 1, while
        // historyCount == 2 at the same address fails ProbeForWrite with ERROR_NOACCESS.
        unsigned char *exact_fit = guard_page - NDU_FRAME_TIMES_SIZE;
        CHECK(!NtUserGetPointerFrameTimes(pid, 2u, exact_fit));
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(NtUserGetPointerFrameTimes(pid, 1u, exact_fit));
        CHECK(check_unsupported_fields_zero(exact_fit));
        CHECK(rd_u64(exact_fit, NDU_OFF_INPUT_START_QPC) > 0u);

        // historyCount > available (1) on valid writable memory fails ERROR_INVALID_PARAMETER.
        uint64_t multi_q[(NDU_FRAME_TIMES_SIZE * 2u) / 8u];
        unsigned char *multi = (unsigned char *)multi_q;
        memset(multi, 0xDD, sizeof(multi_q));
        CHECK(!NtUserGetPointerFrameTimes(pid, 2u, multi));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!NtUserGetPointerFrameTimes(pid, NDU_MAX_HISTORY_COUNT, multi));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        for (size_t i = 0; i < sizeof(multi_q); ++i) {
            CHECK(multi[i] == 0xDDu);
        }

        // Unknown pointer ID on writable buffer fails ERROR_INVALID_PARAMETER.
        CHECK(!NtUserGetPointerFrameTimes(0x2345u, 1u, multi));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        // Cross-thread isolation: foreign thread cannot read this thread's frame.
        ForeignQueryArgs fargs;
        memset(&fargs, 0, sizeof(fargs));
        fargs.fn = NtUserGetPointerFrameTimes;
        fargs.pointer_id = pid;
        HANDLE th = CreateThread(NULL, 0u, foreign_thread_proc, &fargs, 0u, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
        CHECK(CloseHandle(th));
        CHECK(!fargs.ok && fargs.err == ERROR_INVALID_PARAMETER && fargs.canary_byte == 0x61u);

        // Retrieving a non-pointer message clears the thread's current pointer frame.
        CHECK(PostMessageW(hwnd, NDU_WM_USER_PING, 0u, 0));
        CHECK(PeekMessageW(&msg, hwnd, NDU_WM_USER_PING, NDU_WM_USER_PING, PM_REMOVE));
        CHECK(!NtUserGetPointerFrameTimes(pid, 1u, multi));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        // Finish active touch contact before re-injecting.
        unsigned char up[NDU_TOUCH_INFO_SIZE];
        build_touch_info(up, 1u, 90, 90, 0x40000u);
        CHECK(InjectTouchInput(1u, up));
        CHECK(PeekMessageW(&msg, hwnd, NDU_WM_POINTERUP, NDU_WM_POINTERUP, PM_REMOVE));
        CHECK(NtUserGetPointerFrameTimes(pid, 1u, multi));
        CHECK(PeekMessageW(&msg, hwnd, NDU_WM_POINTERLEAVE, NDU_WM_POINTERLEAVE, PM_REMOVE));

        // Destroying the owning window invalidates live ownership immediately.
        CHECK(DestroyWindow(hwnd));
        hwnd = NULL;
        memset(multi, 0x33, NDU_FRAME_TIMES_SIZE);
        CHECK(!NtUserGetPointerFrameTimes(pid, 1u, multi));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        for (size_t i = 0; i < NDU_FRAME_TIMES_SIZE; ++i) {
            CHECK(multi[i] == 0x33u);
        }

        CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
        CHECK(VirtualFree(pair, 0u, MEM_RELEASE));
    }

    // 4. Callback revalidation: destroying the target window inside WM_NCHITTEST
    //    during InjectTouchInput rejects delivery and produces no active frame.
    {
        HWND cb_hwnd = CreateWindowExW(
            0u,
            wc.lpszClassName,
            L"ndu207_cb",
            WS_POPUP | WS_VISIBLE,
            24,
            24,
            280,
            220,
            NULL,
            NULL,
            NULL,
            NULL
        );
        CHECK(cb_hwnd != NULL);

        unsigned char down[NDU_TOUCH_INFO_SIZE];
        build_touch_info(down, 1u, 95, 95, 0x10006u);
        InterlockedExchange(&g_nchittest_mode, 2);
        CHECK(!InjectTouchInput(1u, down));
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(!PeekMessageW(&msg, NULL, NDU_WM_POINTERUPDATE, NDU_WM_POINTERLEAVE, PM_REMOVE));
        uint64_t cb_q[NDU_FRAME_TIMES_SIZE / 8u];
        memset(cb_q, 0x7E, sizeof(cb_q));
        CHECK(!NtUserGetPointerFrameTimes(2u, 1u, cb_q));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    CHECK(UnregisterClassW(wc.lpszClassName, NULL));
    puts("PASS zero_ndu207");
    return 0;
}
