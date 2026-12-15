// Verified Win64 dynamic guest test for DirectComposition blurred wallpaper:
// - win32u!NtDCompositionSetBlurredWallpaperSurface(HANDLE shared, const RECT *) -> NTSTATUS
//
// Primary binary references:
// - win32kbase.sys 10.0.26100.863:
//   * NtDCompositionSetBlurredWallpaperSurface (RVA 0x184530): when shared != NULL
//     validates/copies *rect under SEH (-> STATUS_INVALID_PARAMETER on NULL or fault)
//     before checking the default connection. The interactive session has one
//     even when the caller has no explicit compositor handle.
//   * CConnection / CSystemChannel blurred wallpaper helpers (RVAs 0x184620,
//     0x1846b8, 0x1847cc): resolves CompositionObjectType=1 with read access (1)
//     requiring 0xbb shared visual surface, retains one object reference across
//     set/update, releases on replacement/clear/owner exit.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE                     0x4000u

#define STATUS_SUCCESS_VAL              ((LONG)0x00000000L)
#define STATUS_INVALID_HANDLE_VAL       ((LONG)0xC0000008L)
#define STATUS_INVALID_PARAMETER_VAL    ((LONG)0xC000000DL)
#define STATUS_ACCESS_DENIED_VAL        ((LONG)0xC0000022L)
#define STATUS_OBJECT_TYPE_MISMATCH_VAL ((LONG)0xC0000024L)

#define CMD_CREATE_RESOURCE             2u
#define CMD_RELEASE_RESOURCE            4u
#define CMD_OPEN_SHARED_HANDLE          9u

#define MIL_TYPE_REGION_GEOMETRY        0x80u
#define MIL_TYPE_VISUAL                 0xB5u
#define MIL_TYPE_VISUAL_SURFACE         0xBBu

typedef LONG (WINAPI *PFN_NtDCompositionSetBlurredWallpaperSurface)(HANDLE, const RECT *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateConnection)(BOOL, void *, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyConnection)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionCreateChannel)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyChannel)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionProcessChannelBatchBuffer)(ULONG, ULONG, ULONG *, BYTE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateSharedResourceHandle)(ULONG, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateSynchronizationObject)(HANDLE *);
typedef HRESULT (WINAPI *PFN_DCompositionCreateSurfaceHandle)(DWORD, void *, HANDLE *);
typedef LONG (WINAPI *PFN_NtQueryObject)(HANDLE, ULONG, void *, ULONG, ULONG *);
typedef LONG (WINAPI *PFN_NtCompareObjects)(HANDLE, HANDLE);

static HANDLE rd_handle(const void *p) {
    uintptr_t v = 0;
    memcpy(&v, p, sizeof(v));
    return (HANDLE)v;
}

static LONG run_batch(
    PFN_NtDCompositionProcessChannelBatchBuffer pBatch,
    ULONG ch_id,
    void *map,
    const uint32_t *words,
    size_t count
) {
    memcpy(map, words, count * sizeof(*words));
    ULONG proc = 0u;
    BYTE del = 0u;
    return pBatch(ch_id, (ULONG)(count * 4u), &proc, &del);
}

static HANDLE create_visual_surface(
    PFN_NtDCompositionProcessChannelBatchBuffer pBatch,
    ULONG ch_id,
    void *map,
    ULONG slot
) {
    const uint32_t w_create[] = {
        CMD_CREATE_RESOURCE, slot, MIL_TYPE_VISUAL_SURFACE, 1u,
        CMD_OPEN_SHARED_HANDLE, slot, 0u, 0u
    };
    if (run_batch(pBatch, ch_id, map, w_create, 8u) != STATUS_SUCCESS_VAL) {
        return NULL;
    }
    HANDLE h = rd_handle((const uint8_t *)map + 6u * 4u);
    const uint32_t w_rel[] = { CMD_RELEASE_RESOURCE, slot };
    if (run_batch(pBatch, ch_id, map, w_rel, 2u) != STATUS_SUCCESS_VAL) {
        if (h) CloseHandle(h);
        return NULL;
    }
    return h;
}

static int query_counts(PFN_NtQueryObject pQuery, HANDLE h, ULONG *hcnt, ULONG *pcnt) {
    BYTE buf[56];
    ULONG ret_len = 0u;
    memset(buf, 0xCC, sizeof(buf));
    if (pQuery(h, 0u, buf, (ULONG)sizeof(buf), &ret_len) != STATUS_SUCCESS_VAL) {
        return 0;
    }
    if (ret_len != (ULONG)sizeof(buf)) {
        return 0;
    }
    memcpy(hcnt, buf + 8u, sizeof(ULONG));
    memcpy(pcnt, buf + 12u, sizeof(ULONG));
    return 1;
}

int main(void) {
    CHECK(sizeof(void *) == 8 && sizeof(HANDLE) == 8 && sizeof(RECT) == 16);

    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    HMODULE ntdll = LoadLibraryW(L"ntdll.dll");
    CHECK(w32u && dcomp && ntdll);
    CHECK(is_port_builtin(w32u) && is_port_builtin(dcomp));

    BIND(w32u, NtDCompositionSetBlurredWallpaperSurface, PFN_NtDCompositionSetBlurredWallpaperSurface);
    BIND(w32u, NtDCompositionCreateConnection, PFN_NtDCompositionCreateConnection);
    BIND(w32u, NtDCompositionDestroyConnection, PFN_NtDCompositionDestroyConnection);
    BIND(w32u, NtDCompositionCreateChannel, PFN_NtDCompositionCreateChannel);
    BIND(w32u, NtDCompositionDestroyChannel, PFN_NtDCompositionDestroyChannel);
    BIND(w32u, NtDCompositionProcessChannelBatchBuffer, PFN_NtDCompositionProcessChannelBatchBuffer);
    BIND(w32u, NtDCompositionCreateSharedResourceHandle, PFN_NtDCompositionCreateSharedResourceHandle);
    BIND(w32u, NtDCompositionCreateSynchronizationObject, PFN_NtDCompositionCreateSynchronizationObject);
    BIND(dcomp, DCompositionCreateSurfaceHandle, PFN_DCompositionCreateSurfaceHandle);
    BIND(ntdll, NtQueryObject, PFN_NtQueryObject);
    BIND(ntdll, NtCompareObjects, PFN_NtCompareObjects);

    const RECT rc1 = { 10, 20, 310, 220 };
    const RECT rc2 = { 0, 0, 640, 480 };
    const DWORD sentinel_err = 0x5490CAFEu;
    const HANDLE sentinel_h = (HANDLE)(uintptr_t)0xDEADBEEFCAFEBABEULL;
    const HANDLE dummy_h = (HANDLE)(uintptr_t)0x1234u;

    BYTE *pair = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *ro = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD old_prot = 0u;
    CHECK(pair && ro);
    memcpy(pair + PAGE_STRIDE - sizeof(RECT), &rc2, sizeof(RECT));
    memcpy(ro, &rc2, sizeof(RECT));
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // 1. Use the implicit interactive session, before creating a compositor handle.
    SetLastError(sentinel_err);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(NULL, NULL) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(NULL, (const RECT *)(pair + PAGE_STRIDE)) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(dummy_h, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(dummy_h, (const RECT *)(void *)(pair + PAGE_STRIDE)) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(dummy_h, (const RECT *)(void *)(pair + PAGE_STRIDE - 4u)) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(dummy_h, (const RECT *)(void *)(pair + PAGE_STRIDE - 1u)) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(GetLastError() == sentinel_err);

    // 2. Standalone 0xbb creation is rejected; create connection + two true 0xbb shared
    //    visual surfaces via channel cmd 2 flag 1 + cmd 9 and release channel bindings.
    HANDLE h_bad = sentinel_h;
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_VISUAL_SURFACE, &h_bad) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(h_bad == sentinel_h);

    HANDLE conn_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(conn_ev != NULL);
    HANDLE conn = NULL;
    CHECK(pNtDCompositionCreateConnection(TRUE, conn_ev, &conn) == STATUS_SUCCESS_VAL && conn != NULL);

    HANDLE ch_h = NULL;
    SIZE_T ch_sz = PAGE_STRIDE;
    void *ch_map = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch_h, &ch_sz, &ch_map) == STATUS_SUCCESS_VAL && ch_h && ch_map);
    ULONG ch_id = (ULONG)(uintptr_t)ch_h;

    HANDLE h1 = create_visual_surface(pNtDCompositionProcessChannelBatchBuffer, ch_id, ch_map, 1u);
    HANDLE h2 = create_visual_surface(pNtDCompositionProcessChannelBatchBuffer, ch_id, ch_map, 2u);
    CHECK(h1 != NULL && h2 != NULL && h1 != h2);

    HANDLE h_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    HANDLE h_sync = NULL, h_surf = NULL, h_vis = NULL, h_reg = NULL;
    CHECK(h_ev != NULL);
    CHECK(pNtDCompositionCreateSynchronizationObject(&h_sync) == STATUS_SUCCESS_VAL && h_sync != NULL);
    CHECK(pDCompositionCreateSurfaceHandle(3u, NULL, &h_surf) == S_OK && h_surf != NULL);
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_VISUAL, &h_vis) == STATUS_SUCCESS_VAL && h_vis != NULL);
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_REGION_GEOMETRY, &h_reg) == STATUS_SUCCESS_VAL && h_reg != NULL);

    HANDLE h_closed = create_visual_surface(pNtDCompositionProcessChannelBatchBuffer, ch_id, ch_map, 3u);
    CHECK(h_closed != NULL);
    CHECK(CloseHandle(h_closed));

    // 3. Validate wrong handles, wrong object/MIL types, and bad RECT guards before first set.
    ULONG h1_hc0 = 0u, h1_pc0 = 0u, h2_hc0 = 0u, h2_pc0 = 0u;
    ULONG hc = 0u, pc = 0u;
    CHECK(query_counts(pNtQueryObject, h1, &h1_hc0, &h1_pc0));
    CHECK(query_counts(pNtQueryObject, h2, &h2_hc0, &h2_pc0));

    SetLastError(sentinel_err);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface((HANDLE)(uintptr_t)0xDEADBEEFULL, &rc1) == STATUS_INVALID_HANDLE_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface((HANDLE)(uintptr_t)~(uintptr_t)0, &rc1) == STATUS_INVALID_HANDLE_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h_closed, &rc1) == STATUS_INVALID_HANDLE_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h_ev, &rc1) == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h_sync, &rc1) == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h_surf, &rc1) == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h_vis, &rc1) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h_reg, &rc1) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h1, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h1, (const RECT *)(void *)(pair + PAGE_STRIDE)) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h1, (const RECT *)(void *)(pair + PAGE_STRIDE - 4u)) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h1, (const RECT *)(void *)(pair + PAGE_STRIDE - 1u)) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(GetLastError() == sentinel_err);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc0 && pc == h1_pc0);
    CHECK(query_counts(pNtQueryObject, h2, &hc, &pc) && hc == h2_hc0 && pc == h2_pc0);

    // 4. Set h1 via odd +1 unaligned RECT with guard bytes: PointerCount +1, HandleCount stable.
    //    Re-setting same resource (same rect or new rect from read-only page) keeps counts unchanged.
    BYTE rect_buf[sizeof(RECT) + 2u];
    memset(rect_buf, 0x5A, sizeof(rect_buf));
    memcpy(rect_buf + 1u, &rc1, sizeof(RECT));
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h1, (const RECT *)(void *)(rect_buf + 1u)) == STATUS_SUCCESS_VAL);
    CHECK(rect_buf[0] == 0x5A && rect_buf[sizeof(rect_buf) - 1u] == 0x5A);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc0 && pc == h1_pc0 + 1u);
    CHECK(query_counts(pNtQueryObject, h2, &hc, &pc) && hc == h2_hc0 && pc == h2_pc0);

    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h1, &rc1) == STATUS_SUCCESS_VAL);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc0 && pc == h1_pc0 + 1u);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h1, (const RECT *)(void *)ro) == STATUS_SUCCESS_VAL);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc0 && pc == h1_pc0 + 1u);

    // 5. Failed replacement attempts preserve existing h1 reference and add nothing to h2.
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h2, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h2, (const RECT *)(void *)(pair + PAGE_STRIDE)) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h2, (const RECT *)(void *)(pair + PAGE_STRIDE - 4u)) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface((HANDLE)(uintptr_t)0xDEADBEEFULL, &rc2) == STATUS_INVALID_HANDLE_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h_ev, &rc2) == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h_vis, &rc2) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc0 && pc == h1_pc0 + 1u);
    CHECK(query_counts(pNtQueryObject, h2, &hc, &pc) && hc == h2_hc0 && pc == h2_pc0);

    // 6. Replacement with h2 (exact page edge before guard) releases h1 and retains h2; NULL clears.
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(
        h2, (const RECT *)(void *)(pair + PAGE_STRIDE - sizeof(RECT))) == STATUS_SUCCESS_VAL);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc0 && pc == h1_pc0);
    CHECK(query_counts(pNtQueryObject, h2, &hc, &pc) && hc == h2_hc0 && pc == h2_pc0 + 1u);

    CHECK(pNtDCompositionSetBlurredWallpaperSurface(NULL, NULL) == STATUS_SUCCESS_VAL);
    CHECK(query_counts(pNtQueryObject, h2, &hc, &pc) && hc == h2_hc0 && pc == h2_pc0);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(NULL, NULL) == STATUS_SUCCESS_VAL);
    CHECK(query_counts(pNtQueryObject, h2, &hc, &pc) && hc == h2_hc0 && pc == h2_pc0);

    // 7. DuplicateHandle access=1 succeeds and works as wallpaper; access=2 is rejected (ACCESS_DENIED).
    HANDLE h1_ro = NULL, h2_wo = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), h1, GetCurrentProcess(), &h1_ro, 1u, FALSE, 0u));
    CHECK(h1_ro != NULL && h1_ro != h1);
    CHECK(DuplicateHandle(GetCurrentProcess(), h2, GetCurrentProcess(), &h2_wo, 2u, FALSE, 0u));
    CHECK(h2_wo != NULL && h2_wo != h2);

    ULONG h1_hc_d = 0u, h1_pc_d = 0u, ro_hc_d = 0u, ro_pc_d = 0u, h2_hc_d = 0u, h2_pc_d = 0u;
    CHECK(query_counts(pNtQueryObject, h1, &h1_hc_d, &h1_pc_d));
    CHECK(query_counts(pNtQueryObject, h1_ro, &ro_hc_d, &ro_pc_d));
    CHECK(query_counts(pNtQueryObject, h2, &h2_hc_d, &h2_pc_d));
    CHECK(h1_hc_d == h1_hc0 + 1u && h1_pc_d == h1_pc0 + 1u);
    CHECK(h2_hc_d == h2_hc0 + 1u && h2_pc_d == h2_pc0 + 1u);
    CHECK(ro_hc_d == h1_hc_d && ro_pc_d == h1_pc_d);
    CHECK(pNtCompareObjects(h1, h1_ro) == STATUS_SUCCESS_VAL);
    CHECK(pNtCompareObjects(h2, h2_wo) == STATUS_SUCCESS_VAL);
    CHECK(pNtCompareObjects(h1, h2_wo) != STATUS_SUCCESS_VAL);
    ULONG info[14];
    CHECK(pNtQueryObject(h1_ro, 0, info, sizeof(info), NULL) == STATUS_SUCCESS_VAL && info[1] == 1u);
    CHECK(pNtQueryObject(h2_wo, 0, info, sizeof(info), NULL) == STATUS_SUCCESS_VAL && info[1] == 2u);

    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h1_ro, &rc1) == STATUS_SUCCESS_VAL);
    CHECK(query_counts(pNtQueryObject, h1_ro, &hc, &pc) && hc == ro_hc_d && pc == ro_pc_d + 1u);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc_d && pc == h1_pc_d + 1u);

    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h2_wo, &rc2) == STATUS_ACCESS_DENIED_VAL);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc_d && pc == h1_pc_d + 1u);
    CHECK(query_counts(pNtQueryObject, h2, &hc, &pc) && hc == h2_hc_d && pc == h2_pc_d);

    CHECK(pNtDCompositionSetBlurredWallpaperSurface(NULL, NULL) == STATUS_SUCCESS_VAL);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc_d && pc == h1_pc_d);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h2_wo, &rc2) == STATUS_ACCESS_DENIED_VAL);
    CHECK(query_counts(pNtQueryObject, h2, &hc, &pc) && hc == h2_hc_d && pc == h2_pc_d);

    CHECK(CloseHandle(h2_wo));
    CHECK(CloseHandle(h1_ro));

    // 8. Disconnect preserves the session wallpaper for a subsequent compositor.
    ULONG h1_hc_r = 0u, h1_pc_r = 0u;
    CHECK(query_counts(pNtQueryObject, h1, &h1_hc_r, &h1_pc_r));
    CHECK(h1_hc_r == h1_hc0 && h1_pc_r == h1_pc0);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h1, &rc1) == STATUS_SUCCESS_VAL);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc_r && pc == h1_pc_r + 1u);

    CHECK(pNtDCompositionDestroyConnection(conn) == STATUS_SUCCESS_VAL);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc_r && pc == h1_pc_r + 1u);

    SetLastError(sentinel_err);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(NULL, &rc2) == STATUS_SUCCESS_VAL);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc_r && pc == h1_pc_r);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h1, &rc1) == STATUS_SUCCESS_VAL);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc_r && pc == h1_pc_r + 1u);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(h1, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionSetBlurredWallpaperSurface(NULL, NULL) == STATUS_SUCCESS_VAL);
    CHECK(GetLastError() == sentinel_err);
    CHECK(query_counts(pNtQueryObject, h1, &hc, &pc) && hc == h1_hc_r && pc == h1_pc_r);

    CHECK(pNtDCompositionDestroyChannel(ch_h) == STATUS_SUCCESS_VAL);
    CHECK(CloseHandle(h_reg));
    CHECK(CloseHandle(h_vis));
    CHECK(CloseHandle(h_surf));
    CHECK(CloseHandle(h_sync));
    CHECK(CloseHandle(h_ev));
    CHECK(CloseHandle(h2));
    CHECK(CloseHandle(h1));
    CHECK(CloseHandle(conn_ev));
    CHECK(VirtualFree(ro, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));

    puts("PASS zero_wall549");
    return 0;
}
