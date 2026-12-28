// Win11 26100 win32kbase RVA 15ca0 NtUpdateInputSinkTransforms(entries, count)
// on win32u.dll: DWM peer gate, 0x48-byte stride, write access (2), sequential
// commit-until-failure, duplicate sharing, and visual transform consumers.
#include "check.h"
#include <stddef.h>

#define NT_OK ((LONG)0)
#define NT_AV ((LONG)0xc0000005)
#define NT_BAD_HANDLE ((LONG)0xc0000008)
#define NT_DENIED ((LONG)0xc0000022)
#define NT_MISMATCH ((LONG)0xc0000024)
#define PAGE_STRIDE 0x4000u

typedef struct { uint32_t type, pad; uint64_t hwnd; uint8_t data[0x28]; } COMP_QUEUE;
typedef struct { uint32_t cb, view; COMP_QUEUE q[4]; } SINK_V1;
typedef struct { uint32_t cb, view; COMP_QUEUE q[5]; uint32_t flags, pad; } SINK_V3;
typedef struct { HANDLE sink; float m[16]; } XFORM_ENTRY;
typedef struct { float x, y; } PTF;
_Static_assert(sizeof(COMP_QUEUE) == 0x38 && sizeof(SINK_V1) == 0xe8 && sizeof(SINK_V3) == 0x128, "sink");
_Static_assert(sizeof(XFORM_ENTRY) == 0x48 && offsetof(XFORM_ENTRY, m) == 8, "entry");

typedef LONG (WINAPI *UpdateFn)(const void *, ULONG);
typedef LONG (WINAPI *CreateSinkFn)(const void *, HANDLE *);
typedef LONG (WINAPI *HandleFn)(HANDLE);
typedef LONG (WINAPI *DupSinkFn)(HANDLE, HANDLE *);
typedef LONG (WINAPI *QueryQTFn)(HANDLE, uint32_t, void *, void *);
typedef LONG (WINAPI *QueryLuidFn)(HANDLE, uint64_t *);
typedef LONG (WINAPI *CreateConnFn)(BOOL, HANDLE, HANDLE *);
typedef LONG (WINAPI *CreateResFn)(uint32_t, HANDLE *);
typedef BOOL (WINAPI *MapRelFn)(HANDLE, HANDLE, uint32_t, const PTF *, PTF *);
typedef BOOL (WINAPI *AddVisFn)(HANDLE, const uint64_t *);
typedef BOOL (WINAPI *RemVisFn)(const uint64_t *);
typedef BOOL (WINAPI *MapVisFn)(const uint64_t *, const uint64_t *, uint32_t, const PTF *, PTF *);
typedef BOOL (WINAPI *LuidFromPtFn)(uint32_t, const POINT *, uint64_t *, HWND *, float *);
typedef ATOM (WINAPI *RegClsFn)(const WNDCLASSEXW *);
typedef HWND (WINAPI *CreateWndFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *DestroyWndFn)(HWND);
typedef LRESULT (WINAPI *DefProcFn)(HWND, UINT, WPARAM, LPARAM);
#define GET(m, t, n) ((t)(void *)GetProcAddress(m, #n))

static const float k_id[16]    = { 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1 };
static const float k_m1[16]    = { 2,0.5f,0,0.125f, -0.25f,1.5f,0,-0.0625f, 0,0,1,0, 12,-7,0,1 };
static const float k_m1_w1[16] = { 9.5f,10.5f,0,0.125f, -4,-3.5f,0,-0.0625f, 0,0,1,0, 72,73,0,1 };
static const float k_m2[16]    = { 0.5f,0,0,0, 0,2,0,0, 0,0,1,0, -10,25,0,1 };
static const float k_m3[16]    = { 1.5f,0.25f,0,0, -0.5f,0.75f,0,0, 0,0,1,0, -0.0f,3.25f,0,1 };
static const float k_m4[16]    = { 3,0,0,0, 0,0.5f,0,0, 0,0,1,0, 5,-4,0,1 };

static int f_eq(float a, float b) { float d = a - b; return (d < 0 ? -d : d) < 1e-4f; }
static int mat_eq(const float a[16], const float b[16]) {
    for (int i = 0; i < 16; ++i) if (!f_eq(a[i], b[i])) return 0;
    return 1;
}
static XFORM_ENTRY mk(HANDLE h, const float m[16]) {
    XFORM_ENTRY e; e.sink = h; memcpy(e.m, m, sizeof(e.m)); return e;
}
static int check_qt(QueryQTFn qt, HANDLE h, const float exp[16]) {
    COMP_QUEUE q; float got[16];
    memset(&q, 0x55, sizeof(q)); memset(got, 0x77, sizeof(got));
    return qt(h, 1, &q, got) == NT_OK && q.type == 2 && memcmp(got, exp, sizeof(got)) == 0;
}
static HWND make_win(RegClsFn reg, CreateWndFn cw, DefProcFn def, const WCHAR *cls, int x, int y, int w, int h) {
    WNDCLASSEXW wc = { .cbSize = sizeof(wc), .lpfnWndProc = def, .hInstance = GetModuleHandleW(NULL), .lpszClassName = cls };
    (void)reg(&wc);
    return cw(0, cls, L"", WS_POPUP | WS_VISIBLE, x, y, w, h, NULL, NULL, wc.hInstance, NULL);
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll"), u32 = LoadLibraryW(L"user32.dll");
    CHECK(w32u && u32);
    UpdateFn upd = GET(w32u, UpdateFn, NtUpdateInputSinkTransforms);
    CreateSinkFn mk_exp = GET(w32u, CreateSinkFn, NtCreateCompositionInputSink),
                 mk_imp = GET(w32u, CreateSinkFn, NtCreateImplicitCompositionInputSink);
    HandleFn close_sink = GET(w32u, HandleFn, NtCloseCompositionInputSink),
             rm_conn = GET(w32u, HandleFn, NtDCompositionDestroyConnection);
    DupSinkFn dup_sink = GET(w32u, DupSinkFn, NtDuplicateCompositionInputSink);
    QueryQTFn qt = GET(w32u, QueryQTFn, NtQueryCompositionInputQueueAndTransform);
    QueryLuidFn q_luid = GET(w32u, QueryLuidFn, NtQueryCompositionInputSinkLuid);
    CreateConnFn mk_conn = GET(w32u, CreateConnFn, NtDCompositionCreateConnection);
    CreateResFn mk_res = GET(w32u, CreateResFn, NtDCompositionCreateSharedResourceHandle);
    MapRelFn map_rel = GET(w32u, MapRelFn, NtMapVisualRelativePoints);
    AddVisFn add_vis = GET(w32u, AddVisFn, NtUserAddVisualIdentifier);
    RemVisFn rem_vis = GET(w32u, RemVisFn, NtUserRemoveVisualIdentifier);
    MapVisFn map_vis = GET(w32u, MapVisFn, NtUserMapPointsByVisualIdentifier);
    LuidFromPtFn luid_pt = GET(w32u, LuidFromPtFn, NtUserCompositionInputSinkLuidFromPoint);
    RegClsFn reg = GET(u32, RegClsFn, RegisterClassExW);
    CreateWndFn cw = GET(u32, CreateWndFn, CreateWindowExW);
    DestroyWndFn dw = GET(u32, DestroyWndFn, DestroyWindow);
    DefProcFn def = GET(u32, DefProcFn, DefWindowProcW);
    CHECK(upd && mk_exp && mk_imp && close_sink && dup_sink && qt && q_luid && mk_conn && rm_conn && mk_res);
    CHECK(map_rel && add_vis && rem_vis && map_vis && luid_pt && reg && cw && dw && def);

    HWND w1 = make_win(reg, cw, def, L"s668_w1", 60, 80, 140, 100),
         w2 = make_win(reg, cw, def, L"s668_w2", 200, 100, 120, 90);
    CHECK(w1 && w2);
    SINK_V3 v3 = { .cb = sizeof(v3), .view = 0x6681u };
    v3.q[0].type = 2; v3.q[0].hwnd = (uint64_t)(uintptr_t)w1;
    SINK_V1 v1 = { .cb = sizeof(v1), .view = 0x6682u };
    v1.q[0].type = 2; v1.q[0].hwnd = (uint64_t)(uintptr_t)w2;
    HANDLE s_exp = NULL, s_imp = NULL, s_dup = NULL, s_ro = NULL, shared = NULL,
           ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev && mk_exp(&v3, &s_exp) == NT_OK && s_exp && mk_imp(&v1, &s_imp) == NT_OK && s_imp);
    CHECK(dup_sink(s_exp, &s_dup) == NT_OK && s_dup && s_dup != s_exp && mk_res(0xb5u, &shared) == NT_OK && shared);
    CHECK(DuplicateHandle(GetCurrentProcess(), s_exp, GetCurrentProcess(), &s_ro, 1, FALSE, 0) && s_ro);
    uint64_t vis1 = 0, vis2 = 0;
    CHECK(q_luid(s_exp, &vis1) == NT_OK && vis1 && q_luid(s_imp, &vis2) == NT_OK && vis2 && vis2 != vis1);
    CHECK(add_vis(s_exp, &vis1) && add_vis(s_imp, &vis2) && check_qt(qt, s_exp, k_id) && check_qt(qt, s_imp, k_id));
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, 2u * PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    DWORD old_prot = 0;
    CHECK(pages && VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *guard = pages + PAGE_STRIDE;

    // 1. Denied before DWM connection is established; LastError and transforms untouched.
    XFORM_ENTRY e1 = mk(s_exp, k_m1);
    SetLastError(0x66801111u);
    CHECK(upd(NULL, 0) == NT_DENIED && upd(&e1, 1) == NT_DENIED && GetLastError() == 0x66801111u);
    CHECK(check_qt(qt, s_exp, k_id));

    // 2. Connect local DWM peer; count==0 succeeds; explicit + implicit batch updates both.
    HANDLE conn = NULL;
    CHECK(mk_conn(TRUE, ev, &conn) == NT_OK && conn);
    SetLastError(0x66802222u);
    CHECK(upd(NULL, 0) == NT_OK && upd((void *)(uintptr_t)1, 0) == NT_OK);
    XFORM_ENTRY pair[2] = { mk(s_exp, k_m1), mk(s_imp, k_m2) };
    CHECK(upd(pair, 2) == NT_OK && GetLastError() == 0x66802222u);
    CHECK(check_qt(qt, s_exp, k_m1) && check_qt(qt, s_dup, k_m1) && check_qt(qt, s_ro, k_m1) && check_qt(qt, s_imp, k_m2));

    // 3. Real visual consumers observe nontrivial projective + affine transforms.
    PTF pt = { 4.0f, -8.0f }, out = { 0, 0 }, back = { 0, 0 };
    CHECK(map_rel(s_exp, NULL, 1, &pt, &out) && f_eq(out.x, 71.0f) && f_eq(out.y, 71.5f));
    CHECK(map_rel(s_exp, s_imp, 1, &pt, &out) && f_eq(out.x, -238.0f) && f_eq(out.y, -26.75f));
    CHECK(map_vis(&vis1, NULL, 1, &pt, &out) && f_eq(out.x, 71.0f) && f_eq(out.y, 71.5f));
    CHECK(map_vis(NULL, &vis1, 1, &out, &back) && f_eq(back.x, 4.0f) && f_eq(back.y, -8.0f));
    CHECK(map_vis(&vis1, &vis2, 1, &pt, &out) && f_eq(out.x, -238.0f) && f_eq(out.y, -26.75f));
    POINT hit_pt = { 80, 100 }; uint64_t hit_luid = 0; HWND hit_hwnd = NULL; float hit_m[16] = {0};
    CHECK(luid_pt(0, &hit_pt, &hit_luid, &hit_hwnd, hit_m) && hit_luid == vis1 && hit_hwnd == w1 && mat_eq(hit_m, k_m1_w1));

    // 4. Read-only duplicate (access=1) denies writes; unaligned update via duplicate shares state.
    XFORM_ENTRY ro_e = mk(s_ro, k_m3), dup_e = mk(s_dup, k_m3);
    CHECK(upd(&ro_e, 1) == NT_DENIED && check_qt(qt, s_exp, k_m1));
    BYTE odd[sizeof(XFORM_ENTRY) + 2];
    memset(odd, 0xa5, sizeof(odd)); memcpy(odd + 1, &dup_e, sizeof(dup_e));
    CHECK(upd(odd + 1, 1) == NT_OK && odd[0] == 0xa5 && odd[sizeof(odd) - 1] == 0xa5);
    CHECK(check_qt(qt, s_exp, k_m3) && check_qt(qt, s_ro, k_m3));

    // 5. Invalid, closed, and foreign handles; stops at first failure keeping prior commits.
    CHECK(close_sink(s_exp) == NT_OK);
    XFORM_ENTRY bad_h[6] = { mk(NULL, k_m4), mk(INVALID_HANDLE_VALUE, k_m4), mk(s_exp, k_m4),
                             mk(ev, k_m4), mk(conn, k_m4), mk(shared, k_m4) };
    for (int i = 0; i < 3; ++i) CHECK(upd(&bad_h[i], 1) == NT_BAD_HANDLE);
    for (int i = 3; i < 6; ++i) CHECK(upd(&bad_h[i], 1) == NT_MISMATCH);
    XFORM_ENTRY stop_ro[3] = { mk(s_dup, k_m4), mk(s_ro, k_m1), mk(s_imp, k_m3) };
    CHECK(upd(stop_ro, 3) == NT_DENIED && check_qt(qt, s_dup, k_m4) && check_qt(qt, s_imp, k_m2));
    XFORM_ENTRY stop_for[3] = { mk(s_imp, k_m4), mk(shared, k_m1), mk(s_dup, k_m1) };
    CHECK(upd(stop_for, 3) == NT_MISMATCH && check_qt(qt, s_imp, k_m4) && check_qt(qt, s_dup, k_m4));

    // 6. NULL/guard-page faults; earlier entry before straddling entry stays committed.
    CHECK(upd(NULL, 1) == NT_AV && upd(guard, 1) == NT_AV);
    XFORM_ENTRY g1 = mk(s_dup, k_m1);
    memcpy(guard - 0x20, &g1, 0x20);
    CHECK(upd(guard - 0x20, 1) == NT_AV && check_qt(qt, s_dup, k_m4));
    memcpy(guard - 0x58, &g1, sizeof(g1)); memcpy(guard - 0x10, &g1, 0x10);
    CHECK(upd(guard - 0x58, 2) == NT_AV && check_qt(qt, s_dup, k_m1));

    // 7. Denied after connection destroy; committed transforms and LastError preserved.
    CHECK(rm_conn(conn) == NT_OK);
    SetLastError(0x66807777u);
    CHECK(upd(NULL, 0) == NT_DENIED && upd(&dup_e, 1) == NT_DENIED && GetLastError() == 0x66807777u);
    CHECK(check_qt(qt, s_dup, k_m1) && check_qt(qt, s_imp, k_m4));

    CHECK(rem_vis(&vis1) && rem_vis(&vis2) && close_sink(s_dup) == NT_OK && CloseHandle(s_ro));
    CHECK(close_sink(s_imp) == NT_OK && CloseHandle(shared) && CloseHandle(ev));
    CHECK(dw(w1) && dw(w2) && VirtualFree(pages, 0, MEM_RELEASE));
    puts("PASS zero_sink668");
    return 0;
}
