// Win64 guest verification for win32u.dll DirectComposition channel lifecycle,
// connection-ID slots, frame-ID queries, and frame/target statistics.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define STATUS_SUCCESS             ((LONG)0x00000000)
#define STATUS_ACCESS_VIOLATION    ((LONG)0xC0000005)
#define STATUS_INVALID_HANDLE      ((LONG)0xC0000008)
#define STATUS_INVALID_PARAMETER   ((LONG)0xC000000D)
#define STATUS_NOT_SUPPORTED       ((LONG)0xC00000BB)
#define STATUS_NOT_FOUND           ((LONG)0xC0000225)

#define COMPOSITION_FRAME_ID_CREATED   0
#define COMPOSITION_FRAME_ID_CONFIRMED 1
#define COMPOSITION_FRAME_ID_COMPLETED 2
#define COMPOSITION_STATS_MAX_TARGETS  256u

typedef struct {
    UINT32 numerator;
    UINT32 denominator;
} DxgiRational;

typedef struct {
    INT64 last_frame_time;
    DxgiRational current_composition_rate;
    INT64 current_time;
    INT64 time_frequency;
    INT64 next_estimated_frame_time;
} DcompFrameStatistics;

typedef struct {
    UINT64 start_time;
    UINT64 target_time;
    UINT64 frame_period;
} CompFrameStats;

typedef struct {
    UINT32 display_luid_low;
    INT32  display_luid_high;
    UINT32 render_luid_low;
    INT32  render_luid_high;
    UINT32 vid_pn_source_id;
    UINT32 vid_pn_target_id;
    UINT32 unique_id;
} CompTargetId;

typedef struct {
    UINT32 present_count;
    UINT32 refresh_count;
    UINT32 virtual_refresh_count;
    UINT32 pad;
    UINT64 time;
} CompStats;

typedef struct {
    UINT32 outstanding_presents;
    UINT32 pad;
    UINT64 present_time;
    UINT64 vblank_duration;
    CompStats presented_stats;
    CompStats completed_stats;
} CompTargetStats;

_Static_assert(sizeof(DcompFrameStatistics) == 40, "DCOMPOSITION_FRAME_STATISTICS size");
_Static_assert(sizeof(CompFrameStats) == 24, "COMPOSITION_FRAME_STATS size");
_Static_assert(sizeof(CompTargetId) == 28, "COMPOSITION_TARGET_ID size");
_Static_assert(sizeof(CompStats) == 24, "COMPOSITION_STATS size");
_Static_assert(sizeof(CompTargetStats) == 72, "COMPOSITION_TARGET_STATS size");

typedef LONG (WINAPI *CreateChannelFn)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *DestroyChannelFn)(HANDLE);
typedef LONG (WINAPI *SetChannelConnIdFn)(ULONG, BOOL, UINT64);
typedef LONG (WINAPI *GetFrameIdFn)(INT32, UINT64 *);
typedef LONG (WINAPI *GetFrameStatsFn)(void *, void *);
typedef LONG (WINAPI *GetStatsFn)(const UINT64 *, void *, UINT32, void *, UINT32 *);
typedef LONG (WINAPI *GetTargetStatsFn)(const UINT64 *, const void *, void *);

typedef HRESULT (WINAPI *DCompCreateDeviceFn)(void *, const GUID *, void **);
typedef ATOM (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND (WINAPI *CreateWinExWFn)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int,
    HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);

typedef ULONG (WINAPI *ComReleaseFn)(void *);
typedef HRESULT (WINAPI *DevCommitFn)(void *);
typedef HRESULT (WINAPI *DevCreateTargetFn)(void *, HWND, BOOL, void **);
typedef HRESULT (WINAPI *DevCreateVisualFn)(void *, void **);
typedef HRESULT (WINAPI *TargetSetRootFn)(void *, void *);

static const GUID kIID_IDCompositionDevice = {
    0xc37ea93a, 0xe7aa, 0x450d,
    { 0xb1, 0x6f, 0x97, 0x46, 0xcb, 0x04, 0x07, 0xf3 }
};

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    CHECK(w32u && dcomp && u32);

    CreateChannelFn create_ch = (CreateChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateChannel");
    DestroyChannelFn destroy_ch = (DestroyChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionDestroyChannel");
    SetChannelConnIdFn set_conn_id = (SetChannelConnIdFn)(void *)GetProcAddress(w32u, "NtDCompositionSetChannelConnectionId");
    GetFrameIdFn get_frame_id = (GetFrameIdFn)(void *)GetProcAddress(w32u, "NtDCompositionGetFrameId");
    GetFrameStatsFn get_frame_stats = (GetFrameStatsFn)(void *)GetProcAddress(w32u, "NtDCompositionGetFrameStatistics");
    GetStatsFn get_stats = (GetStatsFn)(void *)GetProcAddress(w32u, "NtDCompositionGetStatistics");
    GetTargetStatsFn get_target_stats = (GetTargetStatsFn)(void *)GetProcAddress(w32u, "NtDCompositionGetTargetStatistics");
    DCompCreateDeviceFn create_device = (DCompCreateDeviceFn)(void *)GetProcAddress(dcomp, "DCompositionCreateDevice");

    RegClassExWFn reg_class = (RegClassExWFn)(void *)GetProcAddress(u32, "RegisterClassExW");
    UnregClassWFn unreg_class = (UnregClassWFn)(void *)GetProcAddress(u32, "UnregisterClassW");
    CreateWinExWFn create_win = (CreateWinExWFn)(void *)GetProcAddress(u32, "CreateWindowExW");
    DestroyWinFn destroy_win = (DestroyWinFn)(void *)GetProcAddress(u32, "DestroyWindow");
    DefWinProcWFn def_wndproc = (DefWinProcWFn)(void *)GetProcAddress(u32, "DefWindowProcW");

    CHECK(create_ch && destroy_ch && set_conn_id && get_frame_id && get_frame_stats && get_stats && get_target_stats);
    CHECK(create_device && reg_class && unreg_class && create_win && destroy_win && def_wndproc);

    // 1. Channel lifecycle + mapped RW section + connection-ID slot contract.
    SetLastError(0x1357);
    BYTE h_buf[10], sz_buf[10], map_buf[10];
    memset(h_buf, 0xAA, sizeof(h_buf));
    memset(sz_buf, 0xBB, sizeof(sz_buf));
    memset(map_buf, 0xCC, sizeof(map_buf));

    SIZE_T req = 0;
    memcpy(sz_buf + 1, &req, sizeof(req));
    CHECK(create_ch((HANDLE *)(h_buf + 1), (SIZE_T *)(sz_buf + 1), (void **)(map_buf + 1)) == STATUS_INVALID_PARAMETER);
    req = (SIZE_T)(65u * 1024u * 1024u);
    memcpy(sz_buf + 1, &req, sizeof(req));
    CHECK(create_ch((HANDLE *)(h_buf + 1), (SIZE_T *)(sz_buf + 1), (void **)(map_buf + 1)) == STATUS_INVALID_PARAMETER);
    CHECK(create_ch(NULL, (SIZE_T *)(sz_buf + 1), (void **)(map_buf + 1)) == STATUS_ACCESS_VIOLATION);
    CHECK(create_ch((HANDLE *)(h_buf + 1), NULL, (void **)(map_buf + 1)) == STATUS_ACCESS_VIOLATION);
    CHECK(create_ch((HANDLE *)(h_buf + 1), (SIZE_T *)(sz_buf + 1), NULL) == STATUS_ACCESS_VIOLATION);

    req = 0x1234;
    memcpy(sz_buf + 1, &req, sizeof(req));
    CHECK(create_ch((HANDLE *)(h_buf + 1), (SIZE_T *)(sz_buf + 1), (void **)(map_buf + 1)) == STATUS_SUCCESS);
    CHECK(h_buf[0] == 0xAA && h_buf[9] == 0xAA);
    CHECK(sz_buf[0] == 0xBB && sz_buf[9] == 0xBB);
    CHECK(map_buf[0] == 0xCC && map_buf[9] == 0xCC);

    HANDLE h_ch = NULL;
    SIZE_T actual_sz = 0;
    void *mapped = NULL;
    memcpy(&h_ch, h_buf + 1, sizeof(h_ch));
    memcpy(&actual_sz, sz_buf + 1, sizeof(actual_sz));
    memcpy(&mapped, map_buf + 1, sizeof(mapped));
    CHECK(h_ch != NULL && actual_sz == 0x2000 && mapped != NULL);

    // Exercise real RW guest batch section memory.
    BYTE *sec = (BYTE *)mapped;
    sec[0] = 0x42;
    sec[actual_sz - 1] = 0x24;
    CHECK(sec[0] == 0x42 && sec[actual_sz - 1] == 0x24);

    // Connection ID slots: independent slot 0 and slot 1, reject overwrite while nonzero.
    ULONG cid = (ULONG)(ULONG_PTR)h_ch;
    CHECK(set_conn_id(cid, FALSE, 0x1122334455667788ULL) == STATUS_SUCCESS);
    CHECK(set_conn_id(cid, FALSE, 0x99AABBCCDDEEFF00ULL) == STATUS_INVALID_PARAMETER);
    CHECK(set_conn_id(cid, TRUE, 0xCAFEBABEDEADBEEFULL) == STATUS_SUCCESS);
    CHECK(set_conn_id(cid, TRUE, 1ULL) == STATUS_INVALID_PARAMETER);
    CHECK(set_conn_id(cid, FALSE, 0ULL) == STATUS_SUCCESS);
    CHECK(set_conn_id(cid, FALSE, 0x77ULL) == STATUS_SUCCESS);
    CHECK(set_conn_id(0, FALSE, 1ULL) == STATUS_INVALID_HANDLE);

    CHECK(destroy_ch(h_ch) == STATUS_SUCCESS);
    CHECK(destroy_ch(h_ch) == STATUS_INVALID_HANDLE);
    CHECK(destroy_ch(NULL) == STATUS_INVALID_HANDLE);
    CHECK(set_conn_id(cid, FALSE, 0ULL) == STATUS_INVALID_HANDLE);
    CHECK(GetLastError() == 0x1357);

    // 2. Real guest DCompositionDevice + HWND target commit -> FrameId / FrameStatistics / Statistics / TargetStatistics.
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = def_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroCompositionGuestWindow";
    CHECK(reg_class(&wc) != 0);

    HWND hwnd = create_win(
        0, wc.lpszClassName, L"ZeroComp", WS_POPUP,
        0, 0, 128, 128, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(hwnd != NULL);

    void *dev = NULL;
    CHECK(create_device(NULL, &kIID_IDCompositionDevice, &dev) == S_OK && dev != NULL);
    void **dev_vtbl = *(void ***)dev;
    ComReleaseFn dev_release = (ComReleaseFn)dev_vtbl[2];
    DevCommitFn dev_commit = (DevCommitFn)dev_vtbl[3];
    DevCreateTargetFn dev_create_target = (DevCreateTargetFn)dev_vtbl[6];
    DevCreateVisualFn dev_create_visual = (DevCreateVisualFn)dev_vtbl[7];

    void *target = NULL;
    void *visual = NULL;
    CHECK(dev_create_target(dev, hwnd, TRUE, &target) == S_OK && target != NULL);
    CHECK(dev_create_visual(dev, &visual) == S_OK && visual != NULL);
    void **target_vtbl = *(void ***)target;
    ComReleaseFn target_release = (ComReleaseFn)target_vtbl[2];
    TargetSetRootFn target_set_root = (TargetSetRootFn)target_vtbl[3];
    void **visual_vtbl = *(void ***)visual;
    ComReleaseFn visual_release = (ComReleaseFn)visual_vtbl[2];

    CHECK(target_set_root(target, visual) == S_OK);
    CHECK(dev_commit(dev) == S_OK);

    SetLastError(0x2468);

    // Unaligned NtDCompositionGetFrameId checks.
    BYTE fid_buf[10];
    memset(fid_buf, 0xEE, sizeof(fid_buf));
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_CREATED, (UINT64 *)(fid_buf + 1)) == STATUS_SUCCESS);
    UINT64 f1 = 0;
    memcpy(&f1, fid_buf + 1, sizeof(f1));
    CHECK(f1 > 0 && fid_buf[0] == 0xEE && fid_buf[9] == 0xEE);

    UINT64 f1_confirmed = 0, f1_completed = 0;
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_CONFIRMED, &f1_confirmed) == STATUS_SUCCESS && f1_confirmed == f1);
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_COMPLETED, &f1_completed) == STATUS_SUCCESS && f1_completed == f1);
    CHECK(get_frame_id(3, &f1_completed) == STATUS_INVALID_PARAMETER);
    CHECK(get_frame_id(-1, &f1_completed) == STATUS_INVALID_PARAMETER);
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_CREATED, NULL) == STATUS_ACCESS_VIOLATION);

    // Unaligned timing and COMPOSITION_CAPABILITY_INFO from the same frame.
    BYTE fstat_buf[42];
    memset(fstat_buf, 0xDD, sizeof(fstat_buf));
    CHECK(get_frame_stats(fstat_buf + 1, NULL) == STATUS_SUCCESS);
    CHECK(fstat_buf[0] == 0xDD && fstat_buf[41] == 0xDD);
    DcompFrameStatistics fs;
    memcpy(&fs, fstat_buf + 1, sizeof(fs));
    CHECK(fs.last_frame_time > 0 && fs.time_frequency > 0);
    CHECK(fs.current_composition_rate.numerator > 0 && fs.current_composition_rate.denominator > 0);
    CHECK(fs.next_estimated_frame_time >= fs.current_time);

    CHECK(fs.current_composition_rate.numerator == fs.time_frequency);
    CHECK((fs.next_estimated_frame_time - fs.last_frame_time) %
          fs.current_composition_rate.denominator == 0);
    BYTE extra[22];
    memset(extra, 0x55, sizeof(extra));
    CHECK(get_frame_stats(fstat_buf + 1, extra + 1) == STATUS_SUCCESS);
    const DWORD caps[5] = {0xb000, 0xc000, 0, 1, 0};
    CHECK(extra[0] == 0x55 && extra[21] == 0x55);
    CHECK(!memcmp(extra + 1, caps, sizeof(caps)));
    memset(fstat_buf, 0xAB, sizeof(fstat_buf));
    CHECK(get_frame_stats(fstat_buf + 1, fstat_buf + 2) == STATUS_ACCESS_VIOLATION);
    CHECK(get_frame_stats(fstat_buf + 1, (void *)1) == STATUS_ACCESS_VIOLATION);
    for (int i = 0; i < 42; ++i) CHECK(fstat_buf[i] == 0xAB);
    CHECK(get_frame_stats(NULL, NULL) == STATUS_INVALID_PARAMETER);

    // Unaligned NtDCompositionGetStatistics (24B + 28B target array).
    BYTE cstats_buf[26];
    memset(cstats_buf, 0x11, sizeof(cstats_buf));
    UINT32 actual_targets = 0;
    CHECK(get_stats((const UINT64 *)(fid_buf + 1), cstats_buf + 1, 0, NULL, &actual_targets) == STATUS_SUCCESS);
    CHECK(cstats_buf[0] == 0x11 && cstats_buf[25] == 0x11 && actual_targets == 1);

    CompFrameStats cfs;
    memcpy(&cfs, cstats_buf + 1, sizeof(cfs));
    CHECK(cfs.start_time > 0 && cfs.frame_period > 0 && cfs.target_time >= cfs.start_time);

    BYTE tid_buf[30];
    memset(tid_buf, 0x22, sizeof(tid_buf));
    actual_targets = 0;
    CHECK(get_stats((const UINT64 *)(fid_buf + 1), cstats_buf + 1, 1, tid_buf + 1, &actual_targets) == STATUS_SUCCESS);
    CHECK(tid_buf[0] == 0x22 && tid_buf[29] == 0x22 && actual_targets == 1);
    CompTargetId tid;
    memcpy(&tid, tid_buf + 1, sizeof(tid));
    CHECK(tid.unique_id == (UINT32)(UINT_PTR)hwnd);
    CHECK(tid.display_luid_low != 0 || tid.display_luid_high != 0);

    // Negative NtDCompositionGetStatistics checks.
    CHECK(get_stats((const UINT64 *)(fid_buf + 1), cstats_buf + 1, COMPOSITION_STATS_MAX_TARGETS + 1, tid_buf + 1, &actual_targets) == STATUS_INVALID_PARAMETER);
    CHECK(get_stats((const UINT64 *)(fid_buf + 1), cstats_buf + 1, 1, NULL, &actual_targets) == STATUS_INVALID_PARAMETER);
    UINT64 bogus_fid = 0;
    CHECK(get_stats(&bogus_fid, cstats_buf + 1, 0, NULL, &actual_targets) == STATUS_NOT_FOUND);
    bogus_fid = 0x00FFFFFFFFFFFFFFULL;
    CHECK(get_stats(&bogus_fid, cstats_buf + 1, 0, NULL, &actual_targets) == STATUS_NOT_FOUND);
    CHECK(get_stats(NULL, cstats_buf + 1, 0, NULL, &actual_targets) == STATUS_ACCESS_VIOLATION);

    // Unaligned NtDCompositionGetTargetStatistics (72B) + present count progression.
    BYTE tstat_buf[74];
    memset(tstat_buf, 0x33, sizeof(tstat_buf));
    CHECK(get_target_stats((const UINT64 *)(fid_buf + 1), tid_buf + 1, tstat_buf + 1) == STATUS_SUCCESS);
    CHECK(tstat_buf[0] == 0x33 && tstat_buf[73] == 0x33);
    CompTargetStats ts1;
    memcpy(&ts1, tstat_buf + 1, sizeof(ts1));
    CHECK(ts1.present_time > 0 && ts1.vblank_duration > 0);
    CHECK(ts1.presented_stats.present_count >= 1);
    CHECK(ts1.completed_stats.present_count == ts1.presented_stats.present_count);

    CHECK(dev_commit(dev) == S_OK);
    UINT64 f2 = 0;
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_CREATED, &f2) == STATUS_SUCCESS && f2 > f1);
    CHECK(get_target_stats(&f2, &tid, tstat_buf + 1) == STATUS_SUCCESS);
    CompTargetStats ts2;
    memcpy(&ts2, tstat_buf + 1, sizeof(ts2));
    CHECK(ts2.presented_stats.present_count == ts1.presented_stats.present_count + 1);

    CompTargetId bad_tid = tid;
    bad_tid.unique_id ^= 0x5555u;
    CHECK(get_target_stats(&f2, &bad_tid, tstat_buf + 1) == STATUS_NOT_FOUND);
    CHECK(get_target_stats(&bogus_fid, &tid, tstat_buf + 1) == STATUS_NOT_FOUND);
    CHECK(get_target_stats(NULL, &tid, tstat_buf + 1) == STATUS_ACCESS_VIOLATION);
    CHECK(get_target_stats(&f2, NULL, tstat_buf + 1) == STATUS_ACCESS_VIOLATION);
    CHECK(get_target_stats(&f2, &tid, NULL) == STATUS_ACCESS_VIOLATION);

    CHECK(GetLastError() == 0x2468);

    visual_release(visual);
    target_release(target);
    dev_release(dev);
    CHECK(destroy_win(hwnd));
    unreg_class(wc.lpszClassName, wc.hInstance);

    puts("PASS zero_composition");
    return 0;
}
