// Dynamic Win64 guest verification for verified dcomp.dll ordinal-only
// forwarders/thunks (crates/win32-rt/src/misc/dcomp/ord307.rs):
//   #1019 (RVA 0x18e81d): PE forwarder -> win32u.NtCreateCompositionInputSink
//   #1028 (RVA 0x18e841): PE forwarder -> win32u.NtDesktopCaptureBits
//   #1033 (RVA 0x06dc30): IAT tail-jump -> win32u.dll!NtVisualCaptureBits
//
// Exercises Win64 2-, 8-, and 9-argument ABI marshaling, odd-aligned guest I/O
// with guard sentinels, guard-page straddle rejection, live composition input
// sink query/dup/close interoperability, live guest window desktop compositing
// with Z-order/cloaking/stride alignment, and deferred batch132 visual capture
// across commit and channel teardown.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS              ((NTSTATUS)0x00000000L)
#define NT_STATUS_ACCESS_VIOLATION     ((NTSTATUS)0xC0000005L)
#define NT_STATUS_INVALID_HANDLE       ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER    ((NTSTATUS)0xC000000DL)
#define NT_STATUS_ACCESS_DENIED        ((NTSTATUS)0xC0000022L)
#define NT_STATUS_OBJECT_TYPE_MISMATCH ((NTSTATUS)0xC0000024L)

#define CIQ_NONE          0u
#define CIQ_MESSAGE       1u
#define CIQ_WINDOW        2u
#define CIQ_COREMESSAGING 3u

#define DXGI_FORMAT_R8G8B8A8_UNORM_VAL 28u
#define DXGI_FORMAT_R8_UNORM_VAL       61u
#define DXGI_FORMAT_B8G8R8A8_UNORM_VAL 87u

#define DWMWA_CLOAK_VAL          13u
#define CMD_CREATE_RESOURCE      2u
#define MIL_RESOURCE_TYPE_VISUAL 0xB5u
#define DEFAULT_DESKTOP_LUID_U64 0xFFFFFFFE00000000ULL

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
    uint32_t queue_types[5];
} COMP_INPUT_QUERY_V2;

_Static_assert(sizeof(COMP_INPUT_QUEUE) == 0x38, "queue size");
_Static_assert(sizeof(COMP_INPUT_SINK_V1) == 0xe8, "v1 size");
_Static_assert(sizeof(COMP_INPUT_SINK_V2) == 0x120, "v2 size");
_Static_assert(sizeof(COMP_INPUT_SINK_V3) == 0x128, "v3 size");
_Static_assert(sizeof(COMP_INPUT_QUERY_V2) == 0x18, "query v2 size");

typedef NTSTATUS (WINAPI *Ord1019Fn)(const void *, HANDLE *);
typedef NTSTATUS (WINAPI *Ord1028Fn)(
    const uint64_t *, int, int, UINT, UINT, UINT, HANDLE, HANDLE);
typedef NTSTATUS (WINAPI *Ord1033Fn)(
    ULONG, ULONG, int, int, UINT, UINT, UINT, HANDLE, HANDLE);

typedef NTSTATUS (WINAPI *PFN_NtCloseCompositionInputSink)(HANDLE);
typedef NTSTATUS (WINAPI *PFN_NtDuplicateCompositionInputSink)(HANDLE, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtQueryCompositionInputIsImplicit)(HANDLE, uint32_t *);
typedef NTSTATUS (WINAPI *PFN_NtQueryCompositionInputQueueAndTransform)(
    HANDLE, uint32_t, void *, void *);
typedef NTSTATUS (WINAPI *PFN_NtQueryCompositionInputSink)(HANDLE, void *);
typedef NTSTATUS (WINAPI *PFN_NtQueryCompositionInputSinkLuid)(HANDLE, uint64_t *);
typedef NTSTATUS (WINAPI *PFN_NtQueryCompositionInputSinkViewId)(HANDLE, uint32_t *);

typedef NTSTATUS (WINAPI *PFN_NtDCompositionCreateChannel)(HANDLE *, SIZE_T *, void **);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionDestroyChannel)(HANDLE);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionCommitChannel)(HANDLE, ULONG *, BYTE *, BYTE, HANDLE);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionProcessChannelBatchBuffer)(
    ULONG, ULONG, ULONG *, BYTE *);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionCreateAndBindSharedSection)(
    ULONG, ULONG, SIZE_T, HANDLE *);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef HDC     (WINAPI *PFN_GetWindowDC)(HWND);
typedef int     (WINAPI *PFN_ReleaseDC)(HWND, HDC);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

typedef HBRUSH  (WINAPI *PFN_CreateSolidBrush)(COLORREF);
typedef HGDIOBJ (WINAPI *PFN_SelectObject)(HDC, HGDIOBJ);
typedef BOOL    (WINAPI *PFN_PatBlt)(HDC, int, int, int, int, DWORD);
typedef BOOL    (WINAPI *PFN_DeleteObject)(HGDIOBJ);
typedef HRESULT (WINAPI *PFN_DwmSetWindowAttribute)(HWND, DWORD, const void *, DWORD);

static void wr_u32(uint8_t *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static uint32_t rd_u32(const uint8_t *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static HANDLE rd_handle(const uint8_t *p) {
    uintptr_t v = 0;
    memcpy(&v, p, sizeof(v));
    return (HANDLE)v;
}

static int fill_section(HANDLE sec, size_t size, uint8_t byte) {
    void *view = MapViewOfFile(sec, FILE_MAP_WRITE, 0, 0, size);
    CHECK(view != NULL);
    memset(view, byte, size);
    CHECK(UnmapViewOfFile(view));
    return 0;
}

static int read_section(HANDLE sec, uint8_t *out, size_t size) {
    void *view = MapViewOfFile(sec, FILE_MAP_READ, 0, 0, size);
    CHECK(view != NULL);
    memcpy(out, view, size);
    CHECK(UnmapViewOfFile(view));
    return 0;
}

static int make_painted_window(
    HWND *out,
    PFN_RegisterClassExW pReg,
    PFN_CreateWindowExW pCreate,
    PFN_GetWindowDC pGetWindowDC,
    PFN_ReleaseDC pReleaseDC,
    PFN_DefWindowProcW pDefProc,
    PFN_CreateSolidBrush pBrush,
    PFN_SelectObject pSelect,
    PFN_PatBlt pPatBlt,
    PFN_DeleteObject pDelObj,
    const WCHAR *cls,
    int x, int y, int w, int h,
    COLORREF color
) {
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = pDefProc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = cls;
    CHECK(pReg(&wc));

    HWND hwnd = pCreate(
        0, cls, L"", WS_POPUP | WS_VISIBLE,
        x, y, w, h, NULL, NULL, wc.hInstance, NULL);
    CHECK(hwnd != NULL);
    HDC hdc = pGetWindowDC(hwnd);
    CHECK(hdc != NULL);
    HBRUSH br = pBrush(color);
    CHECK(br != NULL);
    HGDIOBJ old = pSelect(hdc, br);
    CHECK(pPatBlt(hdc, 0, 0, w, h, PATCOPY));
    pSelect(hdc, old);
    CHECK(pDelObj(br));
    pReleaseDC(hwnd, hdc);
    *out = hwnd;
    return 0;
}

int main(void) {
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    HMODULE w32u  = LoadLibraryW(L"win32u.dll");
    HMODULE u32   = LoadLibraryW(L"user32.dll");
    HMODULE gdi   = LoadLibraryW(L"gdi32.dll");
    HMODULE dwm   = LoadLibraryW(L"dwmapi.dll");
    CHECK(dcomp && w32u && u32 && gdi && dwm);

    Ord1019Fn p1019 = (Ord1019Fn)(void *)GetProcAddress(dcomp, MAKEINTRESOURCEA(1019));
    Ord1028Fn p1028 = (Ord1028Fn)(void *)GetProcAddress(dcomp, MAKEINTRESOURCEA(1028));
    Ord1033Fn p1033 = (Ord1033Fn)(void *)GetProcAddress(dcomp, MAKEINTRESOURCEA(1033));
    CHECK(p1019 != NULL && p1028 != NULL && p1033 != NULL);

    BIND(w32u, NtCloseCompositionInputSink, PFN_NtCloseCompositionInputSink);
    BIND(w32u, NtDuplicateCompositionInputSink, PFN_NtDuplicateCompositionInputSink);
    BIND(w32u, NtQueryCompositionInputIsImplicit, PFN_NtQueryCompositionInputIsImplicit);
    BIND(w32u, NtQueryCompositionInputQueueAndTransform, PFN_NtQueryCompositionInputQueueAndTransform);
    BIND(w32u, NtQueryCompositionInputSink, PFN_NtQueryCompositionInputSink);
    BIND(w32u, NtQueryCompositionInputSinkLuid, PFN_NtQueryCompositionInputSinkLuid);
    BIND(w32u, NtQueryCompositionInputSinkViewId, PFN_NtQueryCompositionInputSinkViewId);

    BIND(w32u, NtDCompositionCreateChannel, PFN_NtDCompositionCreateChannel);
    BIND(w32u, NtDCompositionDestroyChannel, PFN_NtDCompositionDestroyChannel);
    BIND(w32u, NtDCompositionCommitChannel, PFN_NtDCompositionCommitChannel);
    BIND(w32u, NtDCompositionProcessChannelBatchBuffer, PFN_NtDCompositionProcessChannelBatchBuffer);
    BIND(w32u, NtDCompositionCreateAndBindSharedSection, PFN_NtDCompositionCreateAndBindSharedSection);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, GetWindowDC, PFN_GetWindowDC);
    BIND(u32, ReleaseDC, PFN_ReleaseDC);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);

    BIND(gdi, CreateSolidBrush, PFN_CreateSolidBrush);
    BIND(gdi, SelectObject, PFN_SelectObject);
    BIND(gdi, PatBlt, PFN_PatBlt);
    BIND(gdi, DeleteObject, PFN_DeleteObject);
    BIND(dwm, DwmSetWindowAttribute, PFN_DwmSetWindowAttribute);

    // Guard-page fixture (RW + NOACCESS) and read-only output page.
    uint8_t *pair = (uint8_t *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *ro_page = (uint8_t *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL && ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // -----------------------------------------------------------------------
    // 1. #1019 (win32u.NtCreateCompositionInputSink forwarder)
    // -----------------------------------------------------------------------
    HWND w_sink;
    CHECK(!make_painted_window(&w_sink,
        pRegisterClassExW, pCreateWindowExW, pGetWindowDC, pReleaseDC, pDefWindowProcW,
        pCreateSolidBrush, pSelectObject, pPatBlt, pDeleteObject,
        L"ZeroOrd307Sink", 10, 10, 32, 32, RGB(0x11, 0x22, 0x33)));

    COMP_INPUT_SINK_V3 v3;
    memset(&v3, 0, sizeof(v3));
    v3.cb_size = sizeof(v3);
    v3.view_id = 0x30701019u;
    v3.queues[0].queue_type = CIQ_NONE;
    v3.queues[1].queue_type = CIQ_MESSAGE;
    v3.queues[2].queue_type = CIQ_WINDOW;
    v3.queues[2].hwnd = (uint64_t)(uintptr_t)w_sink;
    for (size_t i = 0; i < sizeof(v3.queues[2].payload); ++i) {
        v3.queues[2].payload[i] = (uint8_t)(0x20u + i);
    }
    v3.queues[3].queue_type = CIQ_COREMESSAGING;
    v3.queues[3].hwnd = (uint64_t)(uintptr_t)w_sink;
    wr_u32(v3.queues[3].payload, (uint32_t)GetCurrentProcessId());
    wr_u32(v3.queues[3].payload + 4, 0xCAFEBABEu);
    v3.queues[4].queue_type = CIQ_WINDOW;
    v3.queues[4].hwnd = (uint64_t)(uintptr_t)w_sink;
    v3.flags = 0u;

    SetLastError(0x30701019u);
    HANDLE sentinel = (HANDLE)(uintptr_t)0x12345678u;
    CHECK(p1019(NULL, &sentinel) == NT_STATUS_INVALID_PARAMETER);
    CHECK(p1019(&v3, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(p1019(pair + PAGE_STRIDE, &sentinel) == NT_STATUS_ACCESS_VIOLATION);
    wr_u32(pair + PAGE_STRIDE - 16u, (uint32_t)sizeof(v3));
    CHECK(p1019(pair + PAGE_STRIDE - 16u, &sentinel) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(p1019(&v3, (HANDLE *)ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(sentinel == (HANDLE)(uintptr_t)0x12345678u);

    COMP_INPUT_SINK_V3 bad_v3 = v3;
    bad_v3.queues[1].queue_type = 4u;
    CHECK(p1019(&bad_v3, &sentinel) == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x30701019u);

    // Odd-aligned V3 input + odd-aligned HANDLE output with guard bytes.
    uint8_t odd_in[sizeof(COMP_INPUT_SINK_V3) + 2];
    uint8_t odd_out[sizeof(HANDLE) + 2];
    memset(odd_in, 0xA5, sizeof(odd_in));
    memset(odd_out, 0x5A, sizeof(odd_out));
    memcpy(odd_in + 1, &v3, sizeof(v3));
    CHECK(p1019(odd_in + 1, (HANDLE *)(odd_out + 1)) == NT_STATUS_SUCCESS);
    CHECK(odd_in[0] == 0xA5u && odd_in[sizeof(odd_in) - 1] == 0xA5u);
    CHECK(odd_out[0] == 0x5Au && odd_out[sizeof(odd_out) - 1] == 0x5Au);
    HANDLE h_v3 = rd_handle(odd_out + 1);
    CHECK(h_v3 != NULL);

    // V1 (0xe8), V2 (0x120), and implicit V3.
    COMP_INPUT_SINK_V1 v1;
    memset(&v1, 0, sizeof(v1));
    v1.cb_size = sizeof(v1);
    v1.view_id = 0x30700001u;
    v1.queues[0].queue_type = CIQ_WINDOW;
    v1.queues[0].hwnd = (uint64_t)(uintptr_t)w_sink;
    HANDLE h_v1 = NULL;
    CHECK(p1019(&v1, &h_v1) == NT_STATUS_SUCCESS && h_v1 != NULL);

    COMP_INPUT_SINK_V2 v2;
    memset(&v2, 0, sizeof(v2));
    v2.cb_size = sizeof(v2);
    v2.view_id = 0x30700002u;
    v2.queues[4].queue_type = CIQ_WINDOW;
    v2.queues[4].hwnd = (uint64_t)(uintptr_t)w_sink;
    HANDLE h_v2 = NULL;
    CHECK(p1019(&v2, &h_v2) == NT_STATUS_SUCCESS && h_v2 != NULL);

    COMP_INPUT_SINK_V3 v3_imp = v3;
    v3_imp.flags = 1u;
    HANDLE h_imp = NULL;
    CHECK(p1019(&v3_imp, &h_imp) == NT_STATUS_SUCCESS && h_imp != NULL);

    // Interop with win32u query / dup / close.
    uint32_t view_id = 0, is_imp = 99u;
    uint64_t luid_v3 = 0, luid_v1 = 0, luid_dup = 0;
    CHECK(pNtQueryCompositionInputSinkViewId(h_v3, &view_id) == NT_STATUS_SUCCESS && view_id == 0x30701019u);
    CHECK(pNtQueryCompositionInputSinkLuid(h_v3, &luid_v3) == NT_STATUS_SUCCESS && luid_v3 != 0);
    CHECK(pNtQueryCompositionInputSinkLuid(h_v1, &luid_v1) == NT_STATUS_SUCCESS && luid_v1 != 0 && luid_v1 != luid_v3);
    CHECK(pNtQueryCompositionInputIsImplicit(h_v3, &is_imp) == NT_STATUS_SUCCESS && is_imp == 0u);
    CHECK(pNtQueryCompositionInputIsImplicit(h_imp, &is_imp) == NT_STATUS_SUCCESS && is_imp == 1u);

    COMP_INPUT_QUERY_V2 q2;
    memset(&q2, 0, sizeof(q2));
    q2.cb_size = sizeof(q2);
    CHECK(pNtQueryCompositionInputSink(h_v3, &q2) == NT_STATUS_SUCCESS);
    CHECK(q2.queue_types[0] == CIQ_NONE && q2.queue_types[1] == CIQ_MESSAGE &&
          q2.queue_types[2] == CIQ_WINDOW && q2.queue_types[3] == CIQ_COREMESSAGING &&
          q2.queue_types[4] == CIQ_WINDOW);

    uint8_t q_out[sizeof(COMP_INPUT_QUEUE)];
    uint8_t xform[0x40];
    CHECK(pNtQueryCompositionInputQueueAndTransform(h_v3, 4u, q_out, xform) == NT_STATUS_SUCCESS);
    CHECK(rd_u32(q_out) == CIQ_COREMESSAGING);
    CHECK(memcmp(q_out + 0x10, v3.queues[3].payload, 0x28) == 0);
    CHECK(rd_u32(xform + 0) == 0x3f800000u && rd_u32(xform + 60) == 0x3f800000u);

    HANDLE h_dup = NULL;
    CHECK(pNtDuplicateCompositionInputSink(h_v3, &h_dup) == NT_STATUS_SUCCESS && h_dup != NULL && h_dup != h_v3);
    CHECK(pNtCloseCompositionInputSink(h_v3) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryCompositionInputSinkLuid(h_v3, &luid_dup) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtQueryCompositionInputSinkLuid(h_dup, &luid_dup) == NT_STATUS_SUCCESS && luid_dup == luid_v3);

    CHECK(pNtCloseCompositionInputSink(h_dup) == NT_STATUS_SUCCESS);
    CHECK(pNtCloseCompositionInputSink(h_v1) == NT_STATUS_SUCCESS);
    CHECK(pNtCloseCompositionInputSink(h_v2) == NT_STATUS_SUCCESS);
    CHECK(pNtCloseCompositionInputSink(h_imp) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x30701019u);
    CHECK(pDestroyWindow(w_sink));

    // -----------------------------------------------------------------------
    // 2. #1028 (win32u.NtDesktopCaptureBits forwarder)
    // -----------------------------------------------------------------------
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE sec_rw = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4096u, NULL);
    HANDLE sec_ro = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READONLY, 0, 4096u, NULL);
    CHECK(ev && sec_rw && sec_ro);

    HANDLE sec_dup_ro = NULL;
    CHECK(DuplicateHandle(
        GetCurrentProcess(), sec_rw, GetCurrentProcess(), &sec_dup_ro,
        FILE_MAP_READ, FALSE, 0));

    SetLastError(0x30701028u);
    CHECK(p1028(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, NULL, sec_rw)
          == NT_STATUS_INVALID_PARAMETER);
    CHECK(p1028(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, NULL)
          == NT_STATUS_INVALID_PARAMETER);
    CHECK(p1028((const uint64_t *)(pair + PAGE_STRIDE), 0, 0, 4, 4,
                DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, sec_rw)
          == NT_STATUS_INVALID_PARAMETER);
    CHECK(p1028((const uint64_t *)(pair + PAGE_STRIDE - 4u), 0, 0, 4, 4,
                DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, sec_rw)
          == NT_STATUS_INVALID_PARAMETER);
    CHECK(p1028(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, sec_rw, sec_rw)
          == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(p1028(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, ev)
          == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(p1028(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, GetCurrentProcess(), sec_rw)
          == NT_STATUS_INVALID_HANDLE);
    CHECK(p1028(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, sec_ro)
          == NT_STATUS_ACCESS_DENIED);
    CHECK(p1028(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, sec_dup_ro)
          == NT_STATUS_ACCESS_DENIED);
    CHECK(WaitForSingleObject(ev, 0) == WAIT_TIMEOUT);
    CHECK(GetLastError() == 0x30701028u);

    HWND w_back, w_front;
    CHECK(!make_painted_window(&w_back,
        pRegisterClassExW, pCreateWindowExW, pGetWindowDC, pReleaseDC, pDefWindowProcW,
        pCreateSolidBrush, pSelectObject, pPatBlt, pDeleteObject,
        L"ZeroOrd307Back", 60, 60, 24, 24, RGB(0x20, 0x40, 0x60)));
    CHECK(!make_painted_window(&w_front,
        pRegisterClassExW, pCreateWindowExW, pGetWindowDC, pReleaseDC, pDefWindowProcW,
        pCreateSolidBrush, pSelectObject, pPatBlt, pDeleteObject,
        L"ZeroOrd307Front", 70, 60, 14, 24, RGB(0xAA, 0xBB, 0xCC)));

    uint8_t odd_luid[10];
    memset(odd_luid, 0x5A, sizeof(odd_luid));
    uint64_t def_luid = DEFAULT_DESKTOP_LUID_U64;
    memcpy(odd_luid + 1, &def_luid, sizeof(def_luid));

    CHECK(!fill_section(sec_rw, 4096u, 0x77u));
    CHECK(p1028((const uint64_t *)(odd_luid + 1), 60, 60, 20, 4,
                DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, sec_rw)
          == NT_STATUS_SUCCESS);
    CHECK(odd_luid[0] == 0x5Au && odd_luid[9] == 0x5Au);
    CHECK(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);
    CHECK(GetLastError() == 0x30701028u);

    uint8_t buf[512];
    CHECK(!read_section(sec_rw, buf, sizeof(buf)));
    CHECK(buf[2 * 4 + 0] == 0x60u && buf[2 * 4 + 1] == 0x40u &&
          buf[2 * 4 + 2] == 0x20u && buf[2 * 4 + 3] == 0xFFu);
    CHECK(buf[12 * 4 + 0] == 0xCCu && buf[12 * 4 + 1] == 0xBBu &&
          buf[12 * 4 + 2] == 0xAAu && buf[12 * 4 + 3] == 0xFFu);
    CHECK(buf[320] == 0x77u);

    DWORD cloak = 1u;
    CHECK(pDwmSetWindowAttribute(w_front, DWMWA_CLOAK_VAL, &cloak, sizeof(cloak)) == S_OK);
    CHECK(ResetEvent(ev));
    CHECK(p1028(NULL, 60, 60, 20, 4, DXGI_FORMAT_R8G8B8A8_UNORM_VAL, ev, sec_rw)
          == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);
    CHECK(!read_section(sec_rw, buf, 320u));
    CHECK(buf[12 * 4 + 0] == 0x20u && buf[12 * 4 + 1] == 0x40u &&
          buf[12 * 4 + 2] == 0x60u && buf[12 * 4 + 3] == 0xFFu);

    cloak = 0u;
    CHECK(pDwmSetWindowAttribute(w_front, DWMWA_CLOAK_VAL, &cloak, sizeof(cloak)) == S_OK);
    CHECK(ResetEvent(ev));
    CHECK(!fill_section(sec_rw, 64u, 0xEEu));
    CHECK(p1028(NULL, 70, 60, 3, 2, DXGI_FORMAT_R8_UNORM_VAL, ev, sec_rw)
          == NT_STATUS_SUCCESS);
    CHECK(!read_section(sec_rw, buf, 16u));
    CHECK(buf[0] == 0xAAu && buf[1] == 0xAAu && buf[2] == 0xAAu && buf[3] == 0x00u);
    CHECK(buf[4] == 0xAAu && buf[5] == 0xAAu && buf[6] == 0xAAu && buf[7] == 0x00u);
    CHECK(buf[8] == 0xEEu);

    CHECK(pDestroyWindow(w_front));
    CHECK(pDestroyWindow(w_back));

    // -----------------------------------------------------------------------
    // 3. #1033 (win32u.dll!NtVisualCaptureBits IAT tail-jump)
    // -----------------------------------------------------------------------
    HANDLE ch = NULL;
    SIZE_T ch_sz = PAGE_STRIDE;
    void *ch_map = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch, &ch_sz, &ch_map) == NT_STATUS_SUCCESS);
    CHECK(ch != NULL && ch_map != NULL);
    ULONG cid = (ULONG)(ULONG_PTR)ch;

    uint32_t create_cmd[4] = { CMD_CREATE_RESOURCE, 1u, MIL_RESOURCE_TYPE_VISUAL, 0u };
    for (size_t i = 0; i < 4u; ++i) {
        wr_u32((uint8_t *)ch_map + i * 4u, create_cmd[i]);
    }
    ULONG processed = 0u;
    BYTE has_del = 0xAAu;
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, 16u, &processed, &has_del) == NT_STATUS_SUCCESS);
    CHECK(processed == 1u);

    HANDLE shared_sec = NULL;
    CHECK(pNtDCompositionCreateAndBindSharedSection(cid, 2u, 4096u, &shared_sec) == NT_STATUS_SUCCESS);
    CHECK(shared_sec != NULL);

    HANDLE vev1 = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE vev2 = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE vsec1 = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4096u, NULL);
    HANDLE vsec2 = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4096u, NULL);
    CHECK(vev1 && vev2 && vsec1 && vsec2);
    CHECK(!fill_section(vsec1, 128u, 0xCCu));
    CHECK(!fill_section(vsec2, 128u, 0xDDu));

    SetLastError(0x30701033u);
    CHECK(p1033(0u, 1u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, vsec1)
          == NT_STATUS_ACCESS_DENIED);
    CHECK(p1033(cid, 2u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, vsec1)
          == NT_STATUS_INVALID_PARAMETER);
    CHECK(p1033(cid, 99u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, vsec1)
          == NT_STATUS_INVALID_PARAMETER);
    CHECK(p1033(cid, 1u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, NULL, vsec1)
          == NT_STATUS_INVALID_PARAMETER);
    CHECK(p1033(cid, 1u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, sec_ro)
          == NT_STATUS_ACCESS_DENIED);
    CHECK(p1033(cid, 1u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vsec1, vsec1)
          == NT_STATUS_OBJECT_TYPE_MISMATCH);

    // Queue #1 -> stays pending until commit.
    CHECK(p1033(cid, 1u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, vsec1)
          == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(vev1, 0) == WAIT_TIMEOUT);
    CHECK(!read_section(vsec1, buf, 4u));
    CHECK(buf[0] == 0xCCu);

    // Overwrite pending capture with #2 (3x2 R8_UNORM = 8 bytes); close caller handle before commit.
    CHECK(p1033(cid, 1u, 0, 0, 3, 2, DXGI_FORMAT_R8_UNORM_VAL, vev2, vsec2)
          == NT_STATUS_SUCCESS);
    HANDLE vsec2_ro = NULL;
    CHECK(DuplicateHandle(
        GetCurrentProcess(), vsec2, GetCurrentProcess(), &vsec2_ro, FILE_MAP_READ, FALSE, 0));
    CHECK(CloseHandle(vsec2));

    ULONG batch_id = 0u;
    BYTE in_sync = 0x55u;
    CHECK(pNtDCompositionCommitChannel(ch, &batch_id, &in_sync, 0u, NULL) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(vev1, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(vev2, 0) == WAIT_OBJECT_0);
    CHECK(!read_section(vsec1, buf, 4u));
    CHECK(buf[0] == 0xCCu);
    CHECK(!read_section(vsec2_ro, buf, 16u));
    for (int i = 0; i < 8; ++i) CHECK(buf[i] == 0x00u);
    for (int i = 8; i < 16; ++i) CHECK(buf[i] == 0xDDu);

    // Pending capture on DestroyChannel signals event; post-destroy rejects.
    CHECK(p1033(cid, 1u, 0, 0, 2, 2, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, vsec1)
          == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(vev1, 0) == WAIT_TIMEOUT);
    CHECK(pNtDCompositionDestroyChannel(ch) == NT_STATUS_SUCCESS);
    CHECK(WaitForSingleObject(vev1, 0) == WAIT_OBJECT_0);
    CHECK(p1033(cid, 1u, 0, 0, 2, 2, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, vsec1)
          == NT_STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == 0x30701033u);

    CHECK(CloseHandle(vsec2_ro));
    CHECK(CloseHandle(vsec1));
    CHECK(CloseHandle(vev2));
    CHECK(CloseHandle(vev1));
    CHECK(CloseHandle(shared_sec));
    CHECK(CloseHandle(sec_dup_ro));
    CHECK(CloseHandle(sec_ro));
    CHECK(CloseHandle(sec_rw));
    CHECK(CloseHandle(ev));
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));

    puts("PASS zero_ord307");
    return 0;
}
