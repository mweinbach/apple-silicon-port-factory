// Companion Win64 test DLL for zero_natural410.c:
//   - Installed into isolated guest System32 and referenced by
//     HKLM\Software\Microsoft\Windows NT\CurrentVersion\Windows\NaturalInputHandler.
//   - Exports DefaultInputHandler with the exact Win64 WNDPROC ABI verified
//     from retail Win11 user32.dll 26100.712 RVA 0x4cdb4 (CallNaturalInputHandler)
//     and RVA 0x4cec8 (LoadNaturalInputHandler):
//       LRESULT WINAPI DefaultInputHandler(HWND, UINT, WPARAM, LPARAM)
//   - Logs every invocation, probes live HGESTUREINFO handles via user32!GetGestureInfo
//     before DefWindowProcW closes them (RVA 0x12209 -> 0x12214), and returns a
//     caller-configured 64-bit LRESULT.
#define _WIN32_WINNT 0x0A00
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define N410_MAX_LOG           24u
#define N410_WM_GESTURE        0x0119u
#define N410_GESTUREINFO_SIZE  0x38u
#define N410_DEFAULT_RET       ((LRESULT)0x4100C0DE12345678LL)

typedef BOOL (WINAPI *fn_get_gesture_info)(uintptr_t, void *);

#pragma pack(push, 1)
typedef struct N410CallEntry {
    uint64_t hwnd;
    uint32_t msg;
    uint32_t tid;
    uint64_t wparam;
    int64_t  lparam;
    int64_t  ret_val;
} N410CallEntry;

typedef struct N410State {
    uint32_t attach_count;
    uint32_t detach_count;
    uint32_t call_count;
    uint32_t log_count;
    uint32_t gesture_probe_ok;
    uint32_t gesture_id;
    uint32_t gesture_flags;
    uint32_t gesture_instance;
    uint32_t gesture_sequence;
    int16_t  gesture_x;
    int16_t  gesture_y;
    uint64_t gesture_target;
    uint64_t gesture_args;
    uint64_t last_hwnd;
    uint32_t last_msg;
    uint32_t last_tid;
    uint64_t last_wparam;
    int64_t  last_lparam;
    int64_t  last_ret;
    N410CallEntry log[N410_MAX_LOG];
} N410State;
#pragma pack(pop)

_Static_assert(sizeof(N410CallEntry) == 40u, "N410CallEntry packed size");
_Static_assert(offsetof(N410State, log) == 0x60u, "N410State.log offset");
_Static_assert(sizeof(N410State) == 0x420u, "N410State packed size");

static volatile LONG g_attach_count = 0;
static volatile LONG g_detach_count = 0;
static LRESULT g_next_return = N410_DEFAULT_RET;
static N410State g_state;

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static int16_t rd_i16(const unsigned char *p, size_t off) {
    int16_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

BOOL WINAPI DllMain(HINSTANCE hinst, DWORD reason, LPVOID reserved) {
    (void)hinst;
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        InterlockedIncrement(&g_attach_count);
    } else if (reason == DLL_PROCESS_DETACH) {
        InterlockedIncrement(&g_detach_count);
    }
    return TRUE;
}

__declspec(dllexport) LRESULT WINAPI DefaultInputHandler(
    HWND hwnd,
    UINT msg,
    WPARAM wparam,
    LPARAM lparam
) {
    LRESULT ret = g_next_return;
    DWORD tid = GetCurrentThreadId();
    uint32_t idx = g_state.call_count;
    g_state.call_count = idx + 1u;

    g_state.last_hwnd = (uint64_t)(uintptr_t)hwnd;
    g_state.last_msg = (uint32_t)msg;
    g_state.last_tid = (uint32_t)tid;
    g_state.last_wparam = (uint64_t)wparam;
    g_state.last_lparam = (int64_t)lparam;
    g_state.last_ret = (int64_t)ret;

    if (g_state.log_count < N410_MAX_LOG) {
        N410CallEntry entry;
        entry.hwnd = (uint64_t)(uintptr_t)hwnd;
        entry.msg = (uint32_t)msg;
        entry.tid = (uint32_t)tid;
        entry.wparam = (uint64_t)wparam;
        entry.lparam = (int64_t)lparam;
        entry.ret_val = (int64_t)ret;
        g_state.log[g_state.log_count] = entry;
        g_state.log_count++;
    }

    if (msg == N410_WM_GESTURE && lparam != 0) {
        g_state.gesture_probe_ok = 0u;
        g_state.gesture_id = 0u;
        g_state.gesture_flags = 0u;
        g_state.gesture_instance = 0u;
        g_state.gesture_sequence = 0u;
        g_state.gesture_x = 0;
        g_state.gesture_y = 0;
        g_state.gesture_target = 0ull;
        g_state.gesture_args = 0ull;

        HMODULE u32 = GetModuleHandleW(L"user32.dll");
        if (u32 != NULL) {
            fn_get_gesture_info pGetGestureInfo =
                (fn_get_gesture_info)(void *)GetProcAddress(u32, "GetGestureInfo");
            if (pGetGestureInfo != NULL) {
                unsigned char gi[N410_GESTUREINFO_SIZE];
                memset(gi, 0, sizeof(gi));
                wr_u32(gi, 0x00u, N410_GESTUREINFO_SIZE);
                if (pGetGestureInfo((uintptr_t)lparam, gi)) {
                    g_state.gesture_probe_ok = 1u;
                    g_state.gesture_flags = rd_u32(gi, 0x04u);
                    g_state.gesture_id = rd_u32(gi, 0x08u);
                    g_state.gesture_target = rd_u64(gi, 0x10u);
                    g_state.gesture_x = rd_i16(gi, 0x18u);
                    g_state.gesture_y = rd_i16(gi, 0x1Au);
                    g_state.gesture_instance = rd_u32(gi, 0x1Cu);
                    g_state.gesture_sequence = rd_u32(gi, 0x20u);
                    g_state.gesture_args = rd_u64(gi, 0x28u);
                }
            }
        }
    }

    return ret;
}

__declspec(dllexport) void WINAPI Natural410Configure(LRESULT next_return, BOOL reset_log) {
    g_next_return = next_return;
    if (reset_log) {
        memset(&g_state, 0, sizeof(g_state));
    }
}

__declspec(dllexport) BOOL WINAPI Natural410ReadState(void *out_buf, DWORD out_size) {
    if (out_buf == NULL || out_size < (DWORD)sizeof(N410State)) {
        return FALSE;
    }
    N410State snap;
    memcpy(&snap, &g_state, sizeof(snap));
    snap.attach_count = (uint32_t)InterlockedCompareExchange(&g_attach_count, 0, 0);
    snap.detach_count = (uint32_t)InterlockedCompareExchange(&g_detach_count, 0, 0);
    memcpy(out_buf, &snap, sizeof(snap));
    return TRUE;
}
