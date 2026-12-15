// Verified Win64 dynamic guest test for win32u visual identifier & point-based
// composition input sink syscalls backed by win32u/visual86.rs:
//   NtUserAddVisualIdentifier, NtUserRemoveVisualIdentifier,
//   NtUserMapPointsByVisualIdentifier,
//   NtUserCompositionInputSinkLuidFromPoint,
//   NtUserCompositionInputSinkViewInstanceIdFromPoint.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS ((NTSTATUS)0x00000000L)

#define CIQ_WINDOW 2u

#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_NOT_ENOUGH_MEMORY
#define ERROR_NOT_ENOUGH_MEMORY 8u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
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
    uint32_t         flags;
    uint32_t         pad;
} COMP_INPUT_SINK_V3;

typedef struct {
    float x;
    float y;
} VISUAL_POINT_F;

_Static_assert(sizeof(COMP_INPUT_QUEUE) == 0x38, "queue size");
_Static_assert(sizeof(COMP_INPUT_SINK_V1) == 0xe8, "v1 size");
_Static_assert(sizeof(COMP_INPUT_SINK_V3) == 0x128, "v3 size");
_Static_assert(sizeof(VISUAL_POINT_F) == 8, "pointf size");

typedef NTSTATUS (WINAPI *PFN_NtCreateCompositionInputSink)(const void *, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtCreateImplicitCompositionInputSink)(const void *, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtCloseCompositionInputSink)(HANDLE);
typedef NTSTATUS (WINAPI *PFN_NtQueryCompositionInputSinkLuid)(HANDLE, uint64_t *);

typedef BOOL (WINAPI *PFN_NtUserAddVisualIdentifier)(HANDLE, const uint64_t *);
typedef BOOL (WINAPI *PFN_NtUserRemoveVisualIdentifier)(const uint64_t *);
typedef BOOL (WINAPI *PFN_NtMapVisualRelativePoints)(
    HANDLE, HANDLE, uint32_t, const VISUAL_POINT_F *, VISUAL_POINT_F *);
typedef NTSTATUS (WINAPI *PFN_NtCompositionSetDropTarget)(HANDLE, const void *, void *);
typedef BOOL (WINAPI *PFN_NtUserMapPointsByVisualIdentifier)(
    const uint64_t *, const uint64_t *, uint32_t, const VISUAL_POINT_F *, VISUAL_POINT_F *);
typedef BOOL (WINAPI *PFN_NtUserCompositionInputSinkLuidFromPoint)(
    uint32_t, const POINT *, uint64_t *, HWND *, float *);
typedef BOOL (WINAPI *PFN_NtUserCompositionInputSinkViewInstanceIdFromPoint)(
    const POINT *, uint32_t *);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_MoveWindow)(HWND, int, int, int, int, BOOL);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

static PFN_RegisterClassExW g_register_class = NULL;
static PFN_CreateWindowExW  g_create_window  = NULL;
static PFN_MoveWindow       g_move_window    = NULL;
static PFN_DestroyWindow    g_destroy_window = NULL;
static PFN_DefWindowProcW   g_def_wndproc    = NULL;

static LRESULT CALLBACK visual86_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static HWND make_window(const wchar_t *cls_name, HWND parent, DWORD style, int x, int y, int w, int h) {
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = visual86_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = cls_name;
    (void)g_register_class(&wc);
    return g_create_window(0, cls_name, L"visual86", style, x, y, w, h, parent, NULL, wc.hInstance, NULL);
}

static int f_eq(float a, float b) {
    float d = a - b;
    if (d < 0.0f) {
        d = -d;
    }
    return d < 1e-4f;
}

static int check_translation_matrix(const float *m, float tx, float ty) {
    return f_eq(m[0], 1.0f) && f_eq(m[1], 0.0f) && f_eq(m[2], 0.0f) && f_eq(m[3], 0.0f)
        && f_eq(m[4], 0.0f) && f_eq(m[5], 1.0f) && f_eq(m[6], 0.0f) && f_eq(m[7], 0.0f)
        && f_eq(m[8], 0.0f) && f_eq(m[9], 0.0f) && f_eq(m[10], 1.0f) && f_eq(m[11], 0.0f)
        && f_eq(m[12], tx) && f_eq(m[13], ty) && f_eq(m[14], 0.0f) && f_eq(m[15], 1.0f);
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(win32u != NULL && user32 != NULL);

    BIND(win32u, NtCreateCompositionInputSink, PFN_NtCreateCompositionInputSink);
    BIND(win32u, NtCreateImplicitCompositionInputSink, PFN_NtCreateImplicitCompositionInputSink);
    BIND(win32u, NtCloseCompositionInputSink, PFN_NtCloseCompositionInputSink);
    BIND(win32u, NtQueryCompositionInputSinkLuid, PFN_NtQueryCompositionInputSinkLuid);

    BIND(win32u, NtUserAddVisualIdentifier, PFN_NtUserAddVisualIdentifier);
    BIND(win32u, NtUserRemoveVisualIdentifier, PFN_NtUserRemoveVisualIdentifier);
    BIND(win32u, NtMapVisualRelativePoints, PFN_NtMapVisualRelativePoints);
    BIND(win32u, NtCompositionSetDropTarget, PFN_NtCompositionSetDropTarget);
    BIND(win32u, NtUserMapPointsByVisualIdentifier, PFN_NtUserMapPointsByVisualIdentifier);
    BIND(win32u, NtUserCompositionInputSinkLuidFromPoint, PFN_NtUserCompositionInputSinkLuidFromPoint);
    BIND(win32u, NtUserCompositionInputSinkViewInstanceIdFromPoint, PFN_NtUserCompositionInputSinkViewInstanceIdFromPoint);
    PFN_NtUserCompositionInputSinkLuidFromPoint user_luid =
        (PFN_NtUserCompositionInputSinkLuidFromPoint)(void *)GetProcAddress(user32, MAKEINTRESOURCEA(2550));
    PFN_NtUserCompositionInputSinkViewInstanceIdFromPoint user_view =
        (PFN_NtUserCompositionInputSinkViewInstanceIdFromPoint)(void *)GetProcAddress(user32, MAKEINTRESOURCEA(2610));
    CHECK(user_luid && user_view);

    BIND(user32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(user32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(user32, MoveWindow, PFN_MoveWindow);
    BIND(user32, DestroyWindow, PFN_DestroyWindow);
    BIND(user32, DefWindowProcW, PFN_DefWindowProcW);
    g_register_class = pRegisterClassExW;
    g_create_window  = pCreateWindowExW;
    g_move_window    = pMoveWindow;
    g_destroy_window = pDestroyWindow;
    g_def_wndproc    = pDefWindowProcW;

    // 1. Create live visible top-level windows, a visible child window, and a hidden window.
    HWND w1 = make_window(L"zero_vis86_w1", NULL, WS_POPUP | WS_VISIBLE, 60, 80, 140, 100);
    HWND child = make_window(L"zero_vis86_child", w1, WS_CHILD | WS_VISIBLE, 20, 15, 60, 40);
    HWND w2 = make_window(L"zero_vis86_w2", NULL, WS_POPUP | WS_VISIBLE, 260, 120, 120, 90);
    HWND w_hidden = make_window(L"zero_vis86_hid", NULL, WS_POPUP, 420, 80, 100, 100);
    CHECK(w1 != NULL && child != NULL && w2 != NULL && w_hidden != NULL);

    // 2. Create real explicit (V3) and implicit (V1) composition input sinks bound to windows.
    COMP_INPUT_SINK_V3 s1_desc;
    memset(&s1_desc, 0, sizeof(s1_desc));
    s1_desc.cb_size = sizeof(s1_desc);
    s1_desc.view_id = 0x101u;
    s1_desc.queues[0].queue_type = CIQ_WINDOW;
    s1_desc.queues[0].hwnd = (uint64_t)(uintptr_t)w1;

    HANDLE s1 = NULL;
    uint64_t s1_luid = 0;
    CHECK(pNtCreateCompositionInputSink(&s1_desc, &s1) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryCompositionInputSinkLuid(s1, &s1_luid) == NT_STATUS_SUCCESS);
    CHECK(s1_luid != 0);

    COMP_INPUT_SINK_V1 s2_desc;
    memset(&s2_desc, 0, sizeof(s2_desc));
    s2_desc.cb_size = sizeof(s2_desc);
    s2_desc.view_id = 0x202u;
    s2_desc.queues[0].queue_type = CIQ_WINDOW;
    s2_desc.queues[0].hwnd = (uint64_t)(uintptr_t)w2;

    HANDLE s2 = NULL;
    uint64_t s2_luid = 0;
    CHECK(pNtCreateImplicitCompositionInputSink(&s2_desc, &s2) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryCompositionInputSinkLuid(s2, &s2_luid) == NT_STATUS_SUCCESS);
    CHECK(s2_luid != 0 && s2_luid != s1_luid);

    COMP_INPUT_SINK_V3 sh_desc;
    memset(&sh_desc, 0, sizeof(sh_desc));
    sh_desc.cb_size = sizeof(sh_desc);
    sh_desc.view_id = 0x303u;
    sh_desc.queues[0].queue_type = CIQ_WINDOW;
    sh_desc.queues[0].hwnd = (uint64_t)(uintptr_t)w_hidden;

    HANDLE s_hid = NULL;
    uint64_t sh_luid = 0;
    CHECK(pNtCreateCompositionInputSink(&sh_desc, &s_hid) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryCompositionInputSinkLuid(s_hid, &sh_luid) == NT_STATUS_SUCCESS);
    CHECK(sh_luid != 0);

    // 3. Register visual identifiers; LastError must be preserved on success.
    uint64_t vis1 = s1_luid;
    uint64_t vis2 = 0x8600000200000002ULL;
    uint64_t vis_hid = sh_luid;

    SetLastError(0x86001111u);
    CHECK(pNtUserAddVisualIdentifier(s1, &vis1));
    CHECK(pNtUserAddVisualIdentifier(s2, &vis2));
    CHECK(pNtUserAddVisualIdentifier(s_hid, &vis_hid));
    CHECK(GetLastError() == 0x86001111u);

    // Duplicate registration fails with ERROR_INVALID_PARAMETER.
    CHECK(!pNtUserAddVisualIdentifier(s1, &vis1));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Closing the user handle retains the sink reference while the visual ID stays registered.
    HANDLE copy = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), s1, GetCurrentProcess(), &copy, 0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(pNtCloseCompositionInputSink(s1) == NT_STATUS_SUCCESS);
    uint64_t vis_dead = 0x86009999ULL;
    CHECK(!pNtUserAddVisualIdentifier(s1, &vis_dead));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    // 4. MapPointsByVisualIdentifier: local -> desktop, desktop -> local (in-place), cross-visual.
    VISUAL_POINT_F src[2] = { { 10.5f, 20.25f }, { 0.0f, 0.0f } };
    VISUAL_POINT_F dst[2] = { { 0.0f, 0.0f }, { 0.0f, 0.0f } };
    SetLastError(0x867u);
    CHECK(pNtMapVisualRelativePoints(copy, s2, 2, src, dst));
    CHECK(GetLastError() == 0x867u);
    CHECK(f_eq(dst[0].x, -189.5f) && f_eq(dst[0].y, -19.75f));
    CHECK(f_eq(dst[1].x, -200) && f_eq(dst[1].y, -40));
    CHECK(pNtMapVisualRelativePoints(s2, INVALID_HANDLE_VALUE, 2, dst, dst));
    CHECK(f_eq(dst[0].x, 70.5f) && f_eq(dst[0].y, 100.25f));
    CHECK(pNtMapVisualRelativePoints(NULL, copy, 1, dst, dst));
    CHECK(!memcmp(dst, src, sizeof(*src)) && f_eq(dst[1].x, 60) && f_eq(dst[1].y, 80));
    CHECK(!pNtMapVisualRelativePoints(s1, NULL, 1, src, dst) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(pNtMapVisualRelativePoints(s1, s1, 0, NULL, NULL));
    CHECK(!pNtMapVisualRelativePoints(NULL, NULL, 0x20000000, NULL, NULL));
    CHECK(GetLastError() == ERROR_NOT_ENOUGH_MEMORY);
    CHECK(!pNtMapVisualRelativePoints(copy, NULL, 1, (void *)((BYTE *)src + 1), dst));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pNtMapVisualRelativePoints(NULL, copy, 1, src, (void *)((BYTE *)dst + 1)));
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0x86002222u);
    CHECK(pNtUserMapPointsByVisualIdentifier(&vis1, NULL, 2u, src, dst));
    CHECK(f_eq(dst[0].x, 70.5f) && f_eq(dst[0].y, 100.25f));
    CHECK(f_eq(dst[1].x, 60.0f) && f_eq(dst[1].y, 80.0f));
    CHECK(GetLastError() == 0x86002222u);

    // In-place aliasing (desktop -> visual1).
    CHECK(pNtUserMapPointsByVisualIdentifier(NULL, &vis1, 2u, dst, dst));
    CHECK(f_eq(dst[0].x, 10.5f) && f_eq(dst[0].y, 20.25f));
    CHECK(f_eq(dst[1].x, 0.0f) && f_eq(dst[1].y, 0.0f));

    // Cross-visual (visual1 -> visual2).
    CHECK(pNtUserMapPointsByVisualIdentifier(&vis1, &vis2, 2u, src, dst));
    CHECK(f_eq(dst[0].x, 70.5f - 260.0f) && f_eq(dst[0].y, 100.25f - 120.0f));
    CHECK(f_eq(dst[1].x, 60.0f - 260.0f) && f_eq(dst[1].y, 80.0f - 120.0f));

    // Both NULL = identity copy.
    CHECK(pNtUserMapPointsByVisualIdentifier(NULL, NULL, 2u, src, dst));
    CHECK(f_eq(dst[0].x, 10.5f) && f_eq(dst[0].y, 20.25f));

    // 5. Point hit-testing on w1 directly (flags=0) and child resolving ancestor w1 (flags=6).
    POINT pt_w1 = { 70, 90 };
    POINT pt_child = { 95, 110 };
    POINT pt_w2 = { 280, 150 };
    uint64_t out_luid = 0;
    HWND out_hwnd = NULL;
    float out_xform[16];
    memset(out_xform, 0, sizeof(out_xform));

    SetLastError(0x86003333u);
    CHECK(pNtUserCompositionInputSinkLuidFromPoint(0u, &pt_w1, &out_luid, &out_hwnd, out_xform));
    CHECK(out_luid == s1_luid);
    CHECK(out_hwnd == w1);
    CHECK(check_translation_matrix(out_xform, 60.0f, 80.0f));
    CHECK(GetLastError() == 0x86003333u);

    out_luid = 0;
    out_hwnd = NULL;
    CHECK(user_luid(6u, &pt_child, &out_luid, &out_hwnd, NULL));
    CHECK(out_luid == s1_luid);
    CHECK(out_hwnd == w1);

    // Optional out_hwnd == NULL and out_transform == NULL.
    out_luid = 0;
    CHECK(pNtUserCompositionInputSinkLuidFromPoint(0u, &pt_w2, &out_luid, NULL, NULL));
    CHECK(out_luid == s2_luid);

    uint32_t view_id = 0;
    CHECK(user_view(&pt_child, &view_id));
    CHECK(view_id == 0x101u);
    CHECK(pNtUserCompositionInputSinkViewInstanceIdFromPoint(&pt_w2, &view_id));
    CHECK(view_id == 0x202u);

    // 6. Moving w1 dynamically updates both MapPoints and LuidFromPoint transforms.
    CHECK(g_move_window(w1, 140, 110, 140, 100, FALSE));
    CHECK(pNtMapVisualRelativePoints(copy, NULL, 1, src, dst));
    CHECK(f_eq(dst[0].x, 150.5f) && f_eq(dst[0].y, 130.25f));
    POINT pt_moved = { 155, 125 };
    CHECK(pNtUserCompositionInputSinkLuidFromPoint(0u, &pt_moved, &out_luid, &out_hwnd, out_xform));
    CHECK(out_luid == s1_luid);
    CHECK(out_hwnd == w1);
    CHECK(check_translation_matrix(out_xform, 140.0f, 110.0f));
    CHECK(pNtUserMapPointsByVisualIdentifier(&vis1, NULL, 1u, src, dst));
    CHECK(f_eq(dst[0].x, 150.5f) && f_eq(dst[0].y, 130.25f));

    // 7. Hidden window does not hit-test; miss zeroes out_hwnd & out_transform, preserves out_luid & LastError.
    POINT pt_hidden = { 450, 120 };
    out_luid = 0xFEEDFACECAFEBABEULL;
    out_hwnd = w1;
    for (int i = 0; i < 16; ++i) {
        out_xform[i] = 7.0f;
    }
    SetLastError(0x86004444u);
    CHECK(!pNtUserCompositionInputSinkLuidFromPoint(0u, &pt_hidden, &out_luid, &out_hwnd, out_xform));
    CHECK(out_luid == 0xFEEDFACECAFEBABEULL);
    CHECK(out_hwnd == NULL);
    for (int i = 0; i < 16; ++i) {
        CHECK(out_xform[i] == 0.0f);
    }
    CHECK(GetLastError() == 0x86004444u);

    // ViewInstanceIdFromPoint miss does not touch out_view_id (even NULL) and preserves LastError.
    CHECK(!pNtUserCompositionInputSinkViewInstanceIdFromPoint(&pt_hidden, NULL));
    CHECK(GetLastError() == 0x86004444u);

    // 8. Unaligned guest I/O allowed where retail kernel permits it (LUID pointers & out_view_id).
    uint8_t u_luid[sizeof(uint64_t) + 2];
    memset(u_luid, 0xA5, sizeof(u_luid));
    uint64_t extra_luid = 0x8600777712345678ULL;
    memcpy(u_luid + 1, &extra_luid, sizeof(extra_luid));
    CHECK(pNtUserAddVisualIdentifier(s2, (const uint64_t *)(u_luid + 1)));
    CHECK(pNtUserMapPointsByVisualIdentifier((const uint64_t *)(u_luid + 1), NULL, 1u, src, dst));
    CHECK(f_eq(dst[0].x, 270.5f) && f_eq(dst[0].y, 140.25f));
    CHECK(pNtUserRemoveVisualIdentifier((const uint64_t *)(u_luid + 1)));
    CHECK(u_luid[0] == 0xA5 && u_luid[sizeof(uint64_t) + 1] == 0xA5);

    uint8_t u_vid[sizeof(uint32_t) + 2];
    memset(u_vid, 0x5A, sizeof(u_vid));
    CHECK(pNtUserCompositionInputSinkViewInstanceIdFromPoint(&pt_w2, (uint32_t *)(u_vid + 1)));
    uint32_t unaligned_vid = 0;
    memcpy(&unaligned_vid, u_vid + 1, sizeof(unaligned_vid));
    CHECK(unaligned_vid == 0x202u);
    CHECK(u_vid[0] == 0x5A && u_vid[sizeof(uint32_t) + 1] == 0x5A);

    // 9. Negative paths: foreign/null handles, bad counts, misaligned buffers, read-only page, bad flags.
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    CHECK(!pNtUserAddVisualIdentifier(s2, NULL));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pNtUserAddVisualIdentifier(ev, &vis_dead));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pNtUserAddVisualIdentifier(NULL, &vis_dead));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pNtUserAddVisualIdentifier(INVALID_HANDLE_VALUE, &vis_dead));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pNtUserRemoveVisualIdentifier(NULL));
    CHECK(GetLastError() == ERROR_NOACCESS);

    // MapPoints: count == 0 succeeds; count overflow -> ERROR_NOT_ENOUGH_MEMORY; unknown LUID -> ERROR_NOT_FOUND.
    SetLastError(0x86005555u);
    CHECK(pNtUserMapPointsByVisualIdentifier(NULL, NULL, 0u, NULL, NULL));
    CHECK(GetLastError() == 0x86005555u);

    CHECK(!pNtUserMapPointsByVisualIdentifier(&vis1, NULL, 0x20000000u, NULL, NULL));
    CHECK(GetLastError() == ERROR_NOT_ENOUGH_MEMORY);

    VISUAL_POINT_F sentinel_dst = { 99.0f, -99.0f };
    CHECK(!pNtUserMapPointsByVisualIdentifier(&vis_dead, NULL, 1u, src, &sentinel_dst));
    CHECK(GetLastError() == ERROR_NOT_FOUND);
    CHECK(f_eq(sentinel_dst.x, 99.0f) && f_eq(sentinel_dst.y, -99.0f));

    uint32_t aligned_pts[4];
    memset(aligned_pts, 0, sizeof(aligned_pts));
    const VISUAL_POINT_F *mis_src = (const VISUAL_POINT_F *)((const uint8_t *)aligned_pts + 1);
    VISUAL_POINT_F *mis_dst = (VISUAL_POINT_F *)((uint8_t *)aligned_pts + 1);
    CHECK(!pNtUserMapPointsByVisualIdentifier(&vis1, NULL, 1u, mis_src, dst));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pNtUserMapPointsByVisualIdentifier(&vis1, NULL, 1u, src, mis_dst));
    CHECK(GetLastError() == ERROR_NOACCESS);

    void *ro = VirtualAlloc(NULL, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro, 0x1000, PAGE_READONLY, &old_prot));
    CHECK(!pNtMapVisualRelativePoints(copy, NULL, 1, src, ro) && GetLastError() == ERROR_NOACCESS);
    BYTE *pages = VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages && VirtualProtect(pages + 0x4000, 0x4000, PAGE_NOACCESS, &old_prot));
    CHECK(!pNtMapVisualRelativePoints(copy, NULL, 2, (void *)(pages + 0x3ff8), dst));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pNtMapVisualRelativePoints(copy, NULL, 2, src, (void *)(pages + 0x3ff8)));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    CHECK(!pNtUserMapPointsByVisualIdentifier(&vis1, NULL, 1u, src, (VISUAL_POINT_F *)ro));
    CHECK(GetLastError() == ERROR_NOACCESS);

    // LuidFromPoint negative validation.
    CHECK(!pNtUserCompositionInputSinkLuidFromPoint(1u, &pt_moved, &out_luid, &out_hwnd, out_xform));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pNtUserCompositionInputSinkLuidFromPoint(0u, NULL, &out_luid, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pNtUserCompositionInputSinkLuidFromPoint(0u, &pt_moved, NULL, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pNtUserCompositionInputSinkLuidFromPoint(0u, &pt_moved, (uint64_t *)ro, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    uint64_t aligned_u64[3] = { 0, 0, 0 };
    HWND *mis_hwnd = (HWND *)((uint8_t *)aligned_u64 + 4);
    CHECK(!pNtUserCompositionInputSinkLuidFromPoint(0u, &pt_moved, &out_luid, mis_hwnd, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pNtUserCompositionInputSinkLuidFromPoint(0u, &pt_moved, &out_luid, NULL, (float *)ro));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // ViewInstanceIdFromPoint negative validation.
    CHECK(!pNtUserCompositionInputSinkViewInstanceIdFromPoint(NULL, &view_id));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pNtUserCompositionInputSinkViewInstanceIdFromPoint(&pt_moved, NULL));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pNtUserCompositionInputSinkViewInstanceIdFromPoint(&pt_moved, (uint32_t *)ro));
    CHECK(GetLastError() == ERROR_NOACCESS);

    // 10. Teardown: DestroyWindow retires w1 from hit-testing; RemoveVisualIdentifier cleans up visual table.
    // The visual was registered before the drop target changed.
    COMP_INPUT_SINK_V3 drop_desc = {0};
    drop_desc.cb_size = sizeof(drop_desc);
    drop_desc.queues[4] = s1_desc.queues[0];
    HANDLE drop_sink = NULL;
    uint64_t drop_id = 0x860079;
    CHECK(!pNtCreateCompositionInputSink(&drop_desc, &drop_sink));
    CHECK(pNtUserAddVisualIdentifier(drop_sink, &drop_id));
    CHECK(pNtUserMapPointsByVisualIdentifier(&drop_id, NULL, 1, src, dst));
    CHECK(f_eq(dst[0].x, 150.5f));
    CHECK(!pNtCompositionSetDropTarget(drop_sink, &s2_desc.queues[0], NULL));
    CHECK(pNtUserMapPointsByVisualIdentifier(&drop_id, NULL, 1, src, dst));
    CHECK(f_eq(dst[0].x, 270.5f));
    CHECK(pNtUserRemoveVisualIdentifier(&drop_id));
    CHECK(CloseHandle(drop_sink));
    CHECK(g_destroy_window(w1));
    CHECK(pNtMapVisualRelativePoints(copy, NULL, 1, src, dst));
    CHECK(!memcmp(dst, src, sizeof(*src)));
    CHECK(CloseHandle(copy));
    CHECK(!pNtUserCompositionInputSinkLuidFromPoint(0u, &pt_moved, &out_luid, NULL, NULL));
    CHECK(!pNtUserCompositionInputSinkViewInstanceIdFromPoint(&pt_moved, &view_id));

    CHECK(pNtUserRemoveVisualIdentifier(&vis1));
    CHECK(!pNtUserRemoveVisualIdentifier(&vis1));
    CHECK(GetLastError() == ERROR_NOT_FOUND);
    CHECK(!pNtUserMapPointsByVisualIdentifier(&vis1, NULL, 1u, src, dst));
    CHECK(GetLastError() == ERROR_NOT_FOUND);

    // Cleanup remaining resources.
    CHECK(pNtUserRemoveVisualIdentifier(&vis2));
    CHECK(pNtUserRemoveVisualIdentifier(&vis_hid));
    CHECK(pNtCloseCompositionInputSink(s2) == NT_STATUS_SUCCESS);
    CHECK(pNtCloseCompositionInputSink(s_hid) == NT_STATUS_SUCCESS);
    CHECK(CloseHandle(ev));
    CHECK(VirtualFree(ro, 0, MEM_RELEASE));
    CHECK(g_destroy_window(w2));
    CHECK(g_destroy_window(w_hidden));

    puts("PASS zero_visual86");
    return 0;
}
