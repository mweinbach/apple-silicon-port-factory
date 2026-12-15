// Verified Win64 dynamic guest test for win32u composition input sink syscalls
// backed by win32u/sink68.rs:
//   NtCreateCompositionInputSink, NtCreateImplicitCompositionInputSink,
//   NtCloseCompositionInputSink, NtDuplicateCompositionInputSink,
//   NtQueryCompositionInputIsImplicit, NtQueryCompositionInputQueueAndTransform,
//   NtQueryCompositionInputSink, NtQueryCompositionInputSinkLuid,
//   NtQueryCompositionInputSinkViewId.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS              ((NTSTATUS)0x00000000L)
#define NT_STATUS_ACCESS_VIOLATION     ((NTSTATUS)0xC0000005L)
#define NT_STATUS_INVALID_HANDLE       ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER    ((NTSTATUS)0xC000000DL)
#define NT_STATUS_OBJECT_TYPE_MISMATCH ((NTSTATUS)0xC0000024L)
#define NT_STATUS_HANDLE_NOT_CLOSABLE  ((NTSTATUS)0xC0000235L)

#define CIQ_NONE          0u
#define CIQ_MESSAGE       1u
#define CIQ_WINDOW        2u
#define CIQ_COREMESSAGING 3u

#ifndef HANDLE_FLAG_PROTECT_FROM_CLOSE
#define HANDLE_FLAG_PROTECT_FROM_CLOSE 0x00000002u
#endif
#ifndef DUPLICATE_SAME_ACCESS
#define DUPLICATE_SAME_ACCESS 0x00000002u
#endif

typedef struct {
    uint32_t queue_type;
    uint32_t reserved;
    uint64_t hwnd;
    uint8_t  payload[0x28];
} COMP_INPUT_QUEUE;

typedef struct {
    uint32_t         cb_size;
    uint32_t         view_id;
    COMP_INPUT_QUEUE queues[4];
} COMP_INPUT_SINK_V1;

typedef struct {
    uint32_t         cb_size;
    uint32_t         view_id;
    COMP_INPUT_QUEUE queues[5];
} COMP_INPUT_SINK_V2;

typedef struct {
    uint32_t         cb_size;
    uint32_t         view_id;
    COMP_INPUT_QUEUE queues[5];
    uint32_t         flags;
    uint32_t         pad;
} COMP_INPUT_SINK_V3;

typedef struct {
    uint32_t cb_size;
    uint32_t queue_types[4];
} COMP_INPUT_QUERY_V1;

typedef struct {
    uint32_t cb_size;
    uint32_t queue_types[5];
} COMP_INPUT_QUERY_V2;

_Static_assert(sizeof(COMP_INPUT_QUEUE) == 0x38, "queue size");
_Static_assert(sizeof(COMP_INPUT_SINK_V1) == 0xe8, "v1 size");
_Static_assert(sizeof(COMP_INPUT_SINK_V2) == 0x120, "v2 size");
_Static_assert(sizeof(COMP_INPUT_SINK_V3) == 0x128, "v3 size");
_Static_assert(sizeof(COMP_INPUT_QUERY_V1) == 0x14, "query v1 size");
_Static_assert(sizeof(COMP_INPUT_QUERY_V2) == 0x18, "query v2 size");

typedef NTSTATUS (WINAPI *PFN_NtCreateCompositionInputSink)(const void *, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtCreateImplicitCompositionInputSink)(const void *, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtCloseCompositionInputSink)(HANDLE);
typedef NTSTATUS (WINAPI *PFN_NtDuplicateCompositionInputSink)(HANDLE, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtCompositionSetDropTarget)(HANDLE, const void *, void *);
typedef NTSTATUS (WINAPI *PFN_NtQueryCompositionInputIsImplicit)(HANDLE, uint32_t *);
typedef NTSTATUS (WINAPI *PFN_NtQueryCompositionInputQueueAndTransform)(
    HANDLE, uint32_t, void *, void *);
typedef NTSTATUS (WINAPI *PFN_NtQueryCompositionInputSink)(HANDLE, void *);
typedef NTSTATUS (WINAPI *PFN_NtQueryCompositionInputSinkLuid)(HANDLE, uint64_t *);
typedef NTSTATUS (WINAPI *PFN_NtQueryCompositionInputSinkViewId)(HANDLE, uint32_t *);
typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

static PFN_RegisterClassExW g_register_class = NULL;
static PFN_CreateWindowExW  g_create_window  = NULL;
static PFN_DestroyWindow    g_destroy_window = NULL;
static PFN_DefWindowProcW   g_def_wndproc    = NULL;

static int check_identity_matrix(const uint8_t *bytes) {
    static const uint32_t k_ident[16] = {
        0x3f800000u, 0u, 0u, 0u,
        0u, 0x3f800000u, 0u, 0u,
        0u, 0u, 0x3f800000u, 0u,
        0u, 0u, 0u, 0x3f800000u
    };
    for (size_t i = 0; i < 16; ++i) {
        uint32_t v = 0;
        memcpy(&v, bytes + i * 4, sizeof(v));
        if (v != k_ident[i]) {
            return 0;
        }
    }
    return 1;
}

static LRESULT CALLBACK sink68_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static HWND make_guest_window(const wchar_t *cls_name) {
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = sink68_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = cls_name;
    (void)g_register_class(&wc);
    return g_create_window(
        0, cls_name, L"sink68", WS_POPUP,
        16, 16, 120, 80, NULL, NULL, wc.hInstance, NULL);
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(win32u != NULL && user32 != NULL);

    BIND(win32u, NtCreateCompositionInputSink, PFN_NtCreateCompositionInputSink);
    BIND(win32u, NtCreateImplicitCompositionInputSink, PFN_NtCreateImplicitCompositionInputSink);
    BIND(win32u, NtCloseCompositionInputSink, PFN_NtCloseCompositionInputSink);
    BIND(win32u, NtDuplicateCompositionInputSink, PFN_NtDuplicateCompositionInputSink);
    BIND(win32u, NtCompositionSetDropTarget, PFN_NtCompositionSetDropTarget);
    BIND(win32u, NtQueryCompositionInputIsImplicit, PFN_NtQueryCompositionInputIsImplicit);
    BIND(win32u, NtQueryCompositionInputQueueAndTransform, PFN_NtQueryCompositionInputQueueAndTransform);
    BIND(win32u, NtQueryCompositionInputSink, PFN_NtQueryCompositionInputSink);
    BIND(win32u, NtQueryCompositionInputSinkLuid, PFN_NtQueryCompositionInputSinkLuid);
    BIND(win32u, NtQueryCompositionInputSinkViewId, PFN_NtQueryCompositionInputSinkViewId);

    BIND(user32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(user32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(user32, DestroyWindow, PFN_DestroyWindow);
    BIND(user32, DefWindowProcW, PFN_DefWindowProcW);
    g_register_class = pRegisterClassExW;
    g_create_window  = pCreateWindowExW;
    g_destroy_window = pDestroyWindow;
    g_def_wndproc    = pDefWindowProcW;

    HWND w1 = make_guest_window(L"zero_sink68_w1");
    HWND w2 = make_guest_window(L"zero_sink68_w2");
    HWND w_dead = make_guest_window(L"zero_sink68_dead");
    CHECK(w1 != NULL && w2 != NULL && w_dead != NULL);
    CHECK(g_destroy_window(w_dead));

    DWORD pid = GetCurrentProcessId();
    CHECK(pid != 0);

    // 1. V3 explicit sink (0x128) covering all 5 slots and caller-supplied payloads.
    COMP_INPUT_SINK_V3 v3;
    memset(&v3, 0, sizeof(v3));
    v3.cb_size = sizeof(v3);
    v3.view_id = 0x2468ACE0u;

    v3.queues[0].queue_type = CIQ_NONE;
    v3.queues[0].hwnd = (uint64_t)(uintptr_t)w1;
    memset(v3.queues[0].payload, 0xEE, sizeof(v3.queues[0].payload));

    v3.queues[1].queue_type = CIQ_MESSAGE;
    v3.queues[1].hwnd = (uint64_t)(uintptr_t)w2;
    memset(v3.queues[1].payload, 0xDD, sizeof(v3.queues[1].payload));

    v3.queues[2].queue_type = CIQ_WINDOW;
    v3.queues[2].hwnd = (uint64_t)(uintptr_t)w1;
    for (size_t i = 0; i < sizeof(v3.queues[2].payload); ++i) {
        v3.queues[2].payload[i] = (uint8_t)(0x10u + i);
    }

    v3.queues[3].queue_type = CIQ_COREMESSAGING;
    v3.queues[3].hwnd = (uint64_t)(uintptr_t)w2;
    memcpy(v3.queues[3].payload, &pid, sizeof(pid));
    for (size_t i = 4; i < sizeof(v3.queues[3].payload); ++i) {
        v3.queues[3].payload[i] = (uint8_t)(0x50u + i);
    }

    v3.queues[4].queue_type = CIQ_WINDOW;
    v3.queues[4].hwnd = (uint64_t)(uintptr_t)w1;
    for (size_t i = 0; i < sizeof(v3.queues[4].payload); ++i) {
        v3.queues[4].payload[i] = (uint8_t)(0xA0u + i);
    }
    v3.flags = 0u;

    SetLastError(0x68001111u);
    HANDLE h_v3 = NULL;
    CHECK(pNtCreateCompositionInputSink(&v3, &h_v3) == NT_STATUS_SUCCESS);
    CHECK(h_v3 != NULL);
    CHECK(GetLastError() == 0x68001111u);

    uint32_t is_imp = 0x55555555u;
    CHECK(pNtQueryCompositionInputIsImplicit(h_v3, &is_imp) == NT_STATUS_SUCCESS);
    CHECK(is_imp == 0u);

    uint32_t view_id = 0u;
    CHECK(pNtQueryCompositionInputSinkViewId(h_v3, &view_id) == NT_STATUS_SUCCESS);
    CHECK(view_id == 0x2468ACE0u);

    uint64_t luid_v3 = 0u;
    CHECK(pNtQueryCompositionInputSinkLuid(h_v3, &luid_v3) == NT_STATUS_SUCCESS);
    CHECK(luid_v3 != 0u);

    // Query V1 (0x14) preserves trailing 4 bytes; Query V2 (0x18) returns all 5 slots.
    uint8_t qbuf[sizeof(COMP_INPUT_QUERY_V2)];
    memset(qbuf, 0xA5, sizeof(qbuf));
    uint32_t qsz = sizeof(COMP_INPUT_QUERY_V1);
    memcpy(qbuf, &qsz, sizeof(qsz));
    CHECK(pNtQueryCompositionInputSink(h_v3, qbuf) == NT_STATUS_SUCCESS);
    COMP_INPUT_QUERY_V1 q1;
    memcpy(&q1, qbuf, sizeof(q1));
    CHECK(q1.cb_size == sizeof(COMP_INPUT_QUERY_V1));
    CHECK(q1.queue_types[0] == CIQ_NONE);
    CHECK(q1.queue_types[1] == CIQ_MESSAGE);
    CHECK(q1.queue_types[2] == CIQ_WINDOW);
    CHECK(q1.queue_types[3] == CIQ_COREMESSAGING);
    CHECK(qbuf[0x14] == 0xA5 && qbuf[0x15] == 0xA5 && qbuf[0x16] == 0xA5 && qbuf[0x17] == 0xA5);

    qsz = sizeof(COMP_INPUT_QUERY_V2);
    memcpy(qbuf, &qsz, sizeof(qsz));
    CHECK(pNtQueryCompositionInputSink(h_v3, qbuf) == NT_STATUS_SUCCESS);
    COMP_INPUT_QUERY_V2 q2;
    memcpy(&q2, qbuf, sizeof(q2));
    CHECK(q2.cb_size == sizeof(COMP_INPUT_QUERY_V1));
    CHECK(q2.queue_types[4] == CIQ_WINDOW);

    // Queue + transform round-trip for input types 1..5 and out-of-range 0/6.
    COMP_INPUT_QUEUE q_out;
    uint8_t xform[0x40];
    uint8_t zero_queue[sizeof(COMP_INPUT_QUEUE)];
    memset(zero_queue, 0, sizeof(zero_queue));

    memset(&q_out, 0x77, sizeof(q_out));
    memset(xform, 0x88, sizeof(xform));
    CHECK(pNtQueryCompositionInputQueueAndTransform(h_v3, 1u, &q_out, xform) == NT_STATUS_SUCCESS);
    CHECK(memcmp(&q_out, zero_queue, sizeof(q_out)) == 0);
    CHECK(check_identity_matrix(xform));

    CHECK(pNtQueryCompositionInputQueueAndTransform(h_v3, 2u, &q_out, xform) == NT_STATUS_SUCCESS);
    CHECK(q_out.queue_type == CIQ_MESSAGE);
    CHECK(q_out.hwnd == 0u);
    CHECK(memcmp(q_out.payload, zero_queue, sizeof(q_out.payload)) == 0);
    CHECK(check_identity_matrix(xform));

    CHECK(pNtQueryCompositionInputQueueAndTransform(h_v3, 3u, &q_out, xform) == NT_STATUS_SUCCESS);
    CHECK(q_out.queue_type == CIQ_WINDOW);
    CHECK(q_out.reserved == 0u);
    CHECK(q_out.hwnd == (uint64_t)(uintptr_t)w1);
    CHECK(memcmp(q_out.payload, v3.queues[2].payload, sizeof(q_out.payload)) == 0);
    CHECK(check_identity_matrix(xform));

    CHECK(pNtQueryCompositionInputQueueAndTransform(h_v3, 4u, &q_out, xform) == NT_STATUS_SUCCESS);
    CHECK(q_out.queue_type == CIQ_COREMESSAGING);
    CHECK(q_out.hwnd == (uint64_t)(uintptr_t)w2);
    CHECK(memcmp(q_out.payload, v3.queues[3].payload, sizeof(q_out.payload)) == 0);
    CHECK(check_identity_matrix(xform));

    CHECK(pNtQueryCompositionInputQueueAndTransform(h_v3, 5u, &q_out, xform) == NT_STATUS_SUCCESS);
    CHECK(q_out.queue_type == CIQ_WINDOW);
    CHECK(q_out.hwnd == (uint64_t)(uintptr_t)w1);
    CHECK(memcmp(q_out.payload, v3.queues[4].payload, sizeof(q_out.payload)) == 0);

    memset(&q_out, 0xCC, sizeof(q_out));
    CHECK(pNtQueryCompositionInputQueueAndTransform(h_v3, 0u, &q_out, xform) == NT_STATUS_SUCCESS);
    CHECK(memcmp(&q_out, zero_queue, sizeof(q_out)) == 0);
    CHECK(check_identity_matrix(xform));

    memset(&q_out, 0xCC, sizeof(q_out));
    CHECK(pNtQueryCompositionInputQueueAndTransform(h_v3, 6u, &q_out, xform) == NT_STATUS_SUCCESS);
    CHECK(memcmp(&q_out, zero_queue, sizeof(q_out)) == 0);

    // 2. V1 implicit sink (0xe8) & V2 explicit sink (0x120) & V3 caller-flag implicit sink.
    COMP_INPUT_SINK_V1 v1;
    memset(&v1, 0, sizeof(v1));
    v1.cb_size = sizeof(v1);
    v1.view_id = 0x77u;
    v1.queues[0].queue_type = CIQ_WINDOW;
    v1.queues[0].hwnd = (uint64_t)(uintptr_t)w1;

    HANDLE h_imp = NULL;
    CHECK(pNtCreateImplicitCompositionInputSink(&v1, &h_imp) == NT_STATUS_SUCCESS);
    CHECK(h_imp != NULL && h_imp != h_v3);
    CHECK(pNtQueryCompositionInputIsImplicit(h_imp, &is_imp) == NT_STATUS_SUCCESS);
    CHECK(is_imp == 1u);
    CHECK(pNtQueryCompositionInputSinkViewId(h_imp, &view_id) == NT_STATUS_SUCCESS);
    CHECK(view_id == 0x77u);
    uint64_t luid_imp = 0u;
    CHECK(pNtQueryCompositionInputSinkLuid(h_imp, &luid_imp) == NT_STATUS_SUCCESS);
    CHECK(luid_imp != 0u && luid_imp != luid_v3);

    COMP_INPUT_SINK_V2 v2;
    memset(&v2, 0, sizeof(v2));
    v2.cb_size = sizeof(v2);
    v2.view_id = 0x88u;
    v2.queues[4].queue_type = CIQ_MESSAGE;
    HANDLE h_v2 = NULL;
    CHECK(pNtCreateCompositionInputSink(&v2, &h_v2) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryCompositionInputIsImplicit(h_v2, &is_imp) == NT_STATUS_SUCCESS);
    CHECK(is_imp == 0u);
    qsz = sizeof(COMP_INPUT_QUERY_V2);
    memcpy(qbuf, &qsz, sizeof(qsz));
    CHECK(pNtQueryCompositionInputSink(h_v2, qbuf) == NT_STATUS_SUCCESS);
    memcpy(&q2, qbuf, sizeof(q2));
    CHECK(q2.queue_types[4] == CIQ_MESSAGE);
    CHECK(pNtCloseCompositionInputSink(h_v2) == NT_STATUS_SUCCESS);

    v3.flags = 1u;
    HANDLE h_v3_imp = NULL;
    CHECK(pNtCreateCompositionInputSink(&v3, &h_v3_imp) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryCompositionInputIsImplicit(h_v3_imp, &is_imp) == NT_STATUS_SUCCESS);
    CHECK(is_imp == 1u);
    CHECK(pNtCloseCompositionInputSink(h_v3_imp) == NT_STATUS_SUCCESS);

    // 3. Handle duplication (NtDuplicateCompositionInputSink + DuplicateHandle) & close lifetime.
    HANDLE h_dup_nt = NULL;
    CHECK(pNtDuplicateCompositionInputSink(h_imp, &h_dup_nt) == NT_STATUS_SUCCESS);
    CHECK(h_dup_nt != NULL && h_dup_nt != h_imp);

    HANDLE h_dup_win = NULL;
    CHECK(DuplicateHandle(
        GetCurrentProcess(), h_imp, GetCurrentProcess(), &h_dup_win,
        0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(h_dup_win != NULL && h_dup_win != h_imp && h_dup_win != h_dup_nt);

    uint64_t luid_dup = 0u;
    CHECK(pNtQueryCompositionInputSinkLuid(h_dup_nt, &luid_dup) == NT_STATUS_SUCCESS);
    CHECK(luid_dup == luid_imp);
    CHECK(pNtQueryCompositionInputSinkLuid(h_dup_win, &luid_dup) == NT_STATUS_SUCCESS);
    CHECK(luid_dup == luid_imp);

    // The fifth queue belongs to the sink, even on a V1 implicit sink.
    uint8_t raw_target[sizeof(COMP_INPUT_QUEUE) + 1], id_bytes[10];
    memset(id_bytes, 0xa5, sizeof(id_bytes));
    memcpy(raw_target + 1, &v3.queues[3], sizeof(COMP_INPUT_QUEUE));
    CHECK(pNtCompositionSetDropTarget(h_dup_nt, raw_target + 1, id_bytes + 1) == NT_STATUS_SUCCESS);
    CHECK(id_bytes[0] == 0xa5 && id_bytes[9] == 0xa5);
    CHECK(!memcmp(id_bytes + 1, &luid_imp, 8));
    memset(raw_target, 0, sizeof(raw_target));
    q2.cb_size = sizeof(q2);
    CHECK(pNtQueryCompositionInputSink(h_imp, &q2) == NT_STATUS_SUCCESS);
    CHECK(q2.queue_types[4] == CIQ_COREMESSAGING);
    CHECK(pNtQueryCompositionInputQueueAndTransform(h_dup_win, 5, &q_out, xform) == NT_STATUS_SUCCESS);
    CHECK(!memcmp(&q_out, &v3.queues[3], sizeof(q_out)));
    CHECK(pNtCompositionSetDropTarget(h_dup_nt, NULL, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtCompositionSetDropTarget(NULL, &q_out, NULL) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtCompositionSetDropTarget(h_dup_nt, (void *)1, NULL) == NT_STATUS_ACCESS_VIOLATION);
    memset(q_out.payload, 0, sizeof(q_out.payload));
    CHECK(pNtCompositionSetDropTarget(h_dup_nt, &q_out, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtQueryCompositionInputQueueAndTransform(h_imp, 5, &q_out, xform) == NT_STATUS_SUCCESS);
    CHECK(!memcmp(&q_out, zero_queue, sizeof(q_out)));
    q_out.queue_type = CIQ_WINDOW;
    q_out.hwnd = (uintptr_t)w_dead;
    CHECK(pNtCompositionSetDropTarget(h_imp, &q_out, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtCompositionSetDropTarget(h_dup_nt, &v3.queues[2], NULL) == NT_STATUS_SUCCESS);

    // Close original -> duplicates remain live.
    CHECK(pNtCloseCompositionInputSink(h_imp) == NT_STATUS_SUCCESS);
    CHECK(pNtCloseCompositionInputSink(h_imp) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtQueryCompositionInputSinkLuid(h_imp, &luid_dup) == NT_STATUS_INVALID_HANDLE);

    // Protected duplicate returns STATUS_HANDLE_NOT_CLOSABLE until unprotected.
    CHECK(SetHandleInformation(
        h_dup_nt, HANDLE_FLAG_PROTECT_FROM_CLOSE, HANDLE_FLAG_PROTECT_FROM_CLOSE));
    CHECK(pNtCloseCompositionInputSink(h_dup_nt) == NT_STATUS_HANDLE_NOT_CLOSABLE);
    CHECK(pNtQueryCompositionInputSinkViewId(h_dup_nt, &view_id) == NT_STATUS_SUCCESS);
    CHECK(view_id == 0x77u);
    CHECK(SetHandleInformation(h_dup_nt, HANDLE_FLAG_PROTECT_FROM_CLOSE, 0));
    CHECK(pNtCloseCompositionInputSink(h_dup_nt) == NT_STATUS_SUCCESS);

    // Win32 CloseHandle closes the remaining duplicate.
    CHECK(CloseHandle(h_dup_win));
    CHECK(pNtQueryCompositionInputSinkViewId(h_dup_win, &view_id) == NT_STATUS_INVALID_HANDLE);

    // 4. Unaligned guest I/O with sentinel guard bytes.
    uint8_t u_in[sizeof(COMP_INPUT_SINK_V3) + 2];
    memset(u_in, 0x99, sizeof(u_in));
    v3.flags = 0u;
    memcpy(u_in + 1, &v3, sizeof(v3));

    uint8_t u_h[sizeof(HANDLE) + 2];
    memset(u_h, 0xAB, sizeof(u_h));
    CHECK(pNtCreateCompositionInputSink(u_in + 1, (HANDLE *)(u_h + 1)) == NT_STATUS_SUCCESS);
    CHECK(u_h[0] == 0xAB && u_h[sizeof(HANDLE) + 1] == 0xAB);
    HANDLE h_unaligned = NULL;
    memcpy(&h_unaligned, u_h + 1, sizeof(h_unaligned));
    CHECK(h_unaligned != NULL);

    uint8_t u_luid[sizeof(uint64_t) + 2];
    memset(u_luid, 0xCD, sizeof(u_luid));
    CHECK(pNtQueryCompositionInputSinkLuid(h_unaligned, (uint64_t *)(u_luid + 1)) == NT_STATUS_SUCCESS);
    CHECK(u_luid[0] == 0xCD && u_luid[sizeof(uint64_t) + 1] == 0xCD);
    CHECK(pNtCloseCompositionInputSink(h_unaligned) == NT_STATUS_SUCCESS);

    // 5. Negative paths: bad sizes, invalid queue types/HWNDs/PID, foreign handles, read-only page.
    HANDLE h_sentinel = (HANDLE)(uintptr_t)0x12345678u;
    CHECK(pNtCreateCompositionInputSink(NULL, &h_sentinel) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtCreateCompositionInputSink(&v3, NULL) == NT_STATUS_INVALID_PARAMETER);

    COMP_INPUT_SINK_V3 bad = v3;
    bad.cb_size = 0x100u;
    CHECK(pNtCreateCompositionInputSink(&bad, &h_sentinel) == NT_STATUS_INVALID_PARAMETER);

    bad = v3;
    bad.queues[0].queue_type = 4u;
    CHECK(pNtCreateCompositionInputSink(&bad, &h_sentinel) == NT_STATUS_INVALID_PARAMETER);

    bad = v3;
    bad.queues[2].hwnd = (uint64_t)(uintptr_t)w_dead;
    CHECK(pNtCreateCompositionInputSink(&bad, &h_sentinel) == NT_STATUS_INVALID_PARAMETER);

    bad = v3;
    bad.queues[2].hwnd = 0x80000004ull;
    CHECK(pNtCreateCompositionInputSink(&bad, &h_sentinel) == NT_STATUS_INVALID_PARAMETER);

    bad = v3;
    DWORD wrong_pid = pid ^ 1u;
    memcpy(bad.queues[3].payload, &wrong_pid, sizeof(wrong_pid));
    CHECK(pNtCreateCompositionInputSink(&bad, &h_sentinel) == NT_STATUS_INVALID_PARAMETER);
    CHECK(h_sentinel == (HANDLE)(uintptr_t)0x12345678u);

    // Foreign handle -> STATUS_OBJECT_TYPE_MISMATCH.
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    qsz = sizeof(COMP_INPUT_QUERY_V2);
    memcpy(qbuf, &qsz, sizeof(qsz));
    CHECK(pNtDuplicateCompositionInputSink(ev, &h_sentinel) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtQueryCompositionInputIsImplicit(ev, &is_imp) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtQueryCompositionInputSinkLuid(ev, &luid_dup) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtCompositionSetDropTarget(ev, &q_out, NULL) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtQueryCompositionInputSinkViewId(ev, &view_id) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtQueryCompositionInputSink(ev, qbuf) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(pNtQueryCompositionInputQueueAndTransform(ev, 1u, &q_out, xform) == NT_STATUS_OBJECT_TYPE_MISMATCH);

    // NULL and INVALID_HANDLE_VALUE -> STATUS_INVALID_HANDLE.
    CHECK(pNtCloseCompositionInputSink(NULL) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtCloseCompositionInputSink(INVALID_HANDLE_VALUE) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtDuplicateCompositionInputSink(INVALID_HANDLE_VALUE, &h_sentinel) == NT_STATUS_INVALID_HANDLE);

    // Read-only output page -> STATUS_ACCESS_VIOLATION without partial writes.
    void *ro = VirtualAlloc(NULL, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro, 0x1000, PAGE_READONLY, &old_prot));
    CHECK(pNtCompositionSetDropTarget(h_v3, &v3.queues[1], ro) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtQueryCompositionInputQueueAndTransform(h_v3, 5, &q_out, xform) == NT_STATUS_SUCCESS);
    CHECK(q_out.queue_type == CIQ_MESSAGE);
    CHECK(pNtCreateCompositionInputSink(&v3, (HANDLE *)ro) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtDuplicateCompositionInputSink(h_v3, (HANDLE *)ro) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtQueryCompositionInputIsImplicit(h_v3, (uint32_t *)ro) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtQueryCompositionInputSinkLuid(h_v3, (uint64_t *)ro) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtQueryCompositionInputSinkViewId(h_v3, (uint32_t *)ro) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtQueryCompositionInputSink(h_v3, NULL) == NT_STATUS_ACCESS_VIOLATION);
    memset(&q_out, 0x44, sizeof(q_out));
    CHECK(pNtQueryCompositionInputQueueAndTransform(h_v3, 1u, &q_out, ro) == NT_STATUS_ACCESS_VIOLATION);
    for (size_t i = 0; i < sizeof(q_out); ++i) {
        CHECK(((const uint8_t *)&q_out)[i] == 0x44u);
    }

    // Bad query cbSize -> STATUS_INVALID_PARAMETER.
    qsz = 0x10u;
    memcpy(qbuf, &qsz, sizeof(qsz));
    CHECK(pNtQueryCompositionInputSink(h_v3, qbuf) == NT_STATUS_INVALID_PARAMETER);

    // LastError was preserved across all syscalls (except explicit Win32 API calls).
    SetLastError(0x68009999u);
    CHECK(pNtQueryCompositionInputSinkLuid(h_v3, &luid_dup) == NT_STATUS_SUCCESS);
    CHECK(pNtCloseCompositionInputSink(h_v3) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x68009999u);

    CHECK(VirtualFree(ro, 0, MEM_RELEASE));
    CHECK(CloseHandle(ev));
    CHECK(g_destroy_window(w2));
    CHECK(g_destroy_window(w1));

    puts("PASS zero_sink68");
    return 0;
}
