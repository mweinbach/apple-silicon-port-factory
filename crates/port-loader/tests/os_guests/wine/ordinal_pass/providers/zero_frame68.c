// DirectComposition batch confirmation and eviction.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define STATUS_SUCCESS           ((LONG)0x00000000)
#define STATUS_ACCESS_VIOLATION  ((LONG)0xC0000005)
#define STATUS_INVALID_PARAMETER ((LONG)0xC000000D)
#define STATUS_ACCESS_DENIED     ((LONG)0xC0000022)
#define STATUS_NOT_FOUND         ((LONG)0xC0000225)

#define COMPOSITION_FRAME_ID_CONFIRMED 1

typedef struct {
    UINT64 start_time;
    UINT64 target_time;
    UINT64 frame_period;
} CompFrameStats;
_Static_assert(sizeof(CompFrameStats) == 24, "COMPOSITION_FRAME_STATS size");

typedef LONG (WINAPI *CreateChannelFn)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *DestroyChannelFn)(HANDLE);
typedef LONG (WINAPI *CommitChannelFn)(HANDLE, ULONG *, BYTE *, BYTE, HANDLE);
typedef LONG (WINAPI *BindSectionFn)(ULONG, ULONG, SIZE_T, HANDLE *);
typedef LONG (WINAPI *ReleaseAllFn)(ULONG, BYTE *);
typedef LONG (WINAPI *GetFrameIdFn)(INT32, UINT64 *);
typedef LONG (WINAPI *GetStatsFn)(const UINT64 *, void *, UINT32, void *, UINT32 *);
typedef LONG (WINAPI *GetFrameIdFromBatchFn)(ULONG, ULONG, UINT64 *);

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

    CreateChannelFn create_ch =
        (CreateChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionCreateChannel");
    DestroyChannelFn destroy_ch =
        (DestroyChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionDestroyChannel");
    CommitChannelFn commit_ch =
        (CommitChannelFn)(void *)GetProcAddress(w32u, "NtDCompositionCommitChannel");
    GetFrameIdFn get_frame_id =
        (GetFrameIdFn)(void *)GetProcAddress(w32u, "NtDCompositionGetFrameId");
    GetStatsFn get_stats =
        (GetStatsFn)(void *)GetProcAddress(w32u, "NtDCompositionGetStatistics");
    GetFrameIdFromBatchFn get_frame_from_batch =
        (GetFrameIdFromBatchFn)(void *)GetProcAddress(
            w32u, "NtDCompositionGetFrameIdFromBatchId");

    DCompCreateDeviceFn create_device =
        (DCompCreateDeviceFn)(void *)GetProcAddress(dcomp, "DCompositionCreateDevice");
    RegClassExWFn reg_class =
        (RegClassExWFn)(void *)GetProcAddress(u32, "RegisterClassExW");
    UnregClassWFn unreg_class =
        (UnregClassWFn)(void *)GetProcAddress(u32, "UnregisterClassW");
    CreateWinExWFn create_win =
        (CreateWinExWFn)(void *)GetProcAddress(u32, "CreateWindowExW");
    DestroyWinFn destroy_win =
        (DestroyWinFn)(void *)GetProcAddress(u32, "DestroyWindow");
    DefWinProcWFn def_wndproc =
        (DefWinProcWFn)(void *)GetProcAddress(u32, "DefWindowProcW");

    CHECK(create_ch && destroy_ch && commit_ch);
    CHECK(get_frame_id && get_stats && get_frame_from_batch);
    CHECK(create_device && reg_class && unreg_class && create_win && destroy_win && def_wndproc);

    // 1. Create two live composition channels and a real DComp device + HWND target.
    HANDLE ch1 = NULL, ch2 = NULL;
    SIZE_T sz1 = 0x1000, sz2 = 0x1000;
    void *map1 = NULL, *map2 = NULL;
    CHECK(create_ch(&ch1, &sz1, &map1) == STATUS_SUCCESS && ch1 && map1);
    CHECK(create_ch(&ch2, &sz2, &map2) == STATUS_SUCCESS && ch2 && map2);
    ULONG cid1 = (ULONG)(ULONG_PTR)ch1;
    ULONG cid2 = (ULONG)(ULONG_PTR)ch2;
    CHECK(cid1 != 0 && cid2 != 0 && cid1 != cid2);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = def_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroFrame68GuestWindow";
    CHECK(reg_class(&wc) != 0);

    HWND hwnd = create_win(
        0, wc.lpszClassName, L"ZeroFrame68", WS_POPUP,
        0, 0, 64, 64, NULL, NULL, wc.hInstance, NULL);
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

    // 2. NtDCompositionGetFrameIdFromBatchId validation, unaligned copyout,
    //    real channel+frame producer linkage, and 128-slot ring eviction.
    BYTE fid_buf[10];
    memset(fid_buf, 0xAA, sizeof(fid_buf));
    UINT64 sentinel = 0x1122334455667788ULL;
    memcpy(fid_buf + 1, &sentinel, sizeof(sentinel));

    SetLastError(0x68001357u);
    CHECK(get_frame_from_batch(0, 1, NULL) == STATUS_INVALID_PARAMETER);
    CHECK(get_frame_from_batch(cid1, 1, NULL) == STATUS_INVALID_PARAMETER);
    CHECK(get_frame_from_batch(0, 1, (UINT64 *)(fid_buf + 1)) == STATUS_ACCESS_DENIED);
    CHECK(get_frame_from_batch(cid1 ^ 0x7FFFu, 1, (UINT64 *)(fid_buf + 1)) == STATUS_ACCESS_DENIED);
    UINT64 got = 0;
    memcpy(&got, fid_buf + 1, sizeof(got));
    CHECK(got == sentinel);
    CHECK(get_frame_from_batch(cid1, 1, (UINT64 *)(ULONG_PTR)0x10u) == STATUS_ACCESS_VIOLATION);

    CHECK(get_frame_from_batch(cid1, 0, (UINT64 *)(fid_buf + 1)) == STATUS_NOT_FOUND);
    memcpy(&got, fid_buf + 1, sizeof(got));
    CHECK(got == 0ULL);

    ULONG b1 = 0;
    BYTE in_sync = 1;
    CHECK(commit_ch(ch1, &b1, &in_sync, 0, NULL) == STATUS_SUCCESS && b1 == 1u);
    memcpy(fid_buf + 1, &sentinel, sizeof(sentinel));
    CHECK(get_frame_from_batch(cid1, b1, (UINT64 *)(fid_buf + 1)) == STATUS_NOT_FOUND);
    memcpy(&got, fid_buf + 1, sizeof(got));
    CHECK(got == 0ULL);

    CHECK(dev_commit(dev) == S_OK);
    UINT64 f1 = 0;
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_CONFIRMED, &f1) == STATUS_SUCCESS && f1 > 0ULL);
    CHECK(get_frame_from_batch(cid1, b1, (UINT64 *)(fid_buf + 1)) == STATUS_SUCCESS);
    memcpy(&got, fid_buf + 1, sizeof(got));
    CHECK(got == f1 && fid_buf[0] == 0xAA && fid_buf[9] == 0xAA);

    CompFrameStats cfs;
    UINT32 actual_targets = 0;
    memset(&cfs, 0, sizeof(cfs));
    CHECK(get_stats((const UINT64 *)(fid_buf + 1), &cfs, 0, NULL, &actual_targets) == STATUS_SUCCESS);
    CHECK(actual_targets == 1u && cfs.start_time > 0ULL && cfs.frame_period > 0ULL);

    CHECK(get_frame_from_batch(cid2, 1, (UINT64 *)(fid_buf + 1)) == STATUS_NOT_FOUND);
    memcpy(&got, fid_buf + 1, sizeof(got));
    CHECK(got == 0ULL);

    ULONG b2 = 0, c1 = 0;
    CHECK(commit_ch(ch1, &b2, &in_sync, 0, NULL) == STATUS_SUCCESS && b2 == 2u);
    CHECK(commit_ch(ch2, &c1, &in_sync, 0, NULL) == STATUS_SUCCESS && c1 == 1u);
    CHECK(get_frame_from_batch(cid1, b2, (UINT64 *)(fid_buf + 1)) == STATUS_NOT_FOUND);
    CHECK(get_frame_from_batch(cid2, c1, (UINT64 *)(fid_buf + 1)) == STATUS_NOT_FOUND);

    CHECK(dev_commit(dev) == S_OK);
    UINT64 f2 = 0;
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_CONFIRMED, &f2) == STATUS_SUCCESS && f2 > f1);
    CHECK(get_frame_from_batch(cid1, b1, &got) == STATUS_SUCCESS && got == f1);
    CHECK(get_frame_from_batch(cid1, b2, &got) == STATUS_SUCCESS && got == f2);
    CHECK(get_frame_from_batch(cid2, c1, &got) == STATUS_SUCCESS && got == f2);

    ULONG last_b = 0;
    for (int i = 0; i < 127; ++i) {
        CHECK(commit_ch(ch1, &last_b, &in_sync, 0, NULL) == STATUS_SUCCESS);
    }
    CHECK(last_b == 129u);
    CHECK(dev_commit(dev) == S_OK);
    UINT64 f3 = 0;
    CHECK(get_frame_id(COMPOSITION_FRAME_ID_CONFIRMED, &f3) == STATUS_SUCCESS && f3 > f2);

    got = sentinel;
    CHECK(get_frame_from_batch(cid1, 1, &got) == STATUS_NOT_FOUND && got == 0ULL);
    CHECK(get_frame_from_batch(cid1, 2, &got) == STATUS_SUCCESS && got == f2);
    CHECK(get_frame_from_batch(cid1, 129, &got) == STATUS_SUCCESS && got == f3);
    CHECK(GetLastError() == 0x68001357u);

    SetLastError(0x68002468u);
    CHECK(destroy_ch(ch1) == STATUS_SUCCESS);
    got = sentinel;
    CHECK(get_frame_from_batch(cid1, 129, &got) == STATUS_ACCESS_DENIED && got == sentinel);
    CHECK(get_frame_from_batch(cid2, c1, &got) == STATUS_SUCCESS && got == f2);
    CHECK(GetLastError() == 0x68002468u);

    CHECK(destroy_ch(ch2) == STATUS_SUCCESS);
    visual_release(visual);
    target_release(target);
    dev_release(dev);
    CHECK(destroy_win(hwnd));
    CHECK(unreg_class(wc.lpszClassName, wc.hInstance));

    puts("PASS zero_frame68");
    return 0;
}
