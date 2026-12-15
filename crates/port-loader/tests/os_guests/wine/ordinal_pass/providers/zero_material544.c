// Verified Win64 dynamic guest test for DirectComposition desktop material properties:
// - win32u!NtDCompositionSetMaterialProperty(uint64_t desktop_id, uint64_t key, HANDLE shared) -> NTSTATUS
// - win32u!NtDCompositionGetMaterialProperty(uint64_t key, HANDLE *out) -> NTSTATUS
//
// Primary binary references:
// - win32kfull.sys 10.0.19041 x64:
//   * xxxCreateDesktopEx2 (RVA 0x11600f..0x116031): writes 64-bit desktop ID
//     ((rpdesk ^ gCookie) << 32) | gdwDesktopId to *(u64 *)tagDESKTOPINFO.
//   * zzzSetDesktop (RVA 0x0d4790..0x0d47c2): publishes tagDESKTOPINFO user pointer
//     at TEB + 0x820 (Win32ClientInfo + 0x20) and desktop heap base at TEB + 0x828.
// - win32kbase.sys 10.0.19041.1526 (79576A998A0C9DD76C4807FAFC6F05B71):
//   * NtDCompositionSetMaterialProperty (RVA 0x5fcc0): checks DWM / shellExperienceComposer
//     (RVA 0x1cf6ec), looks up/inserts 64-bit (desktop_id, key) in generic table
//     (RVA 0x5e460, comparator 0xad010), resolves shared handle as CompositionObjectType=1
//     (ResourceObject::ResolveHandle RVA 0x89804 -> 0x89894), stores owned ref
//     (MaterialProperty::Store RVA 0x5fdb4; NULL clears).
//   * NtDCompositionGetMaterialProperty (RVA 0x5cd40): queries UserGetDesktopIdForCurrentThread
//     (RVA 0x5ced0, desktop ID read 0x5d047..0x5d055), returns STATUS_NOT_FOUND (0xC0000225)
//     when absent/cleared before probing out, mints fresh read-only handle via
//     CompositionObject::CreateHandle(access=1) (RVA 0x5cdd7..0x5cddb), and copies out
//     under SEH (0x5cdeb..0x5ce09 -> STATUS_ACCESS_VIOLATION on fault, closing handle).
// - win32u.dll 10.0.22621 x64: Get RVA 0x3a80 (syscall 0x112f), Set RVA 0x3c60 (syscall 0x113e);
//   10.0.22000 x64: Get RVA 0x3960, Set RVA 0x3b40 (retired in 10.0.26100).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE                     0x4000u

#define STATUS_SUCCESS_VAL              ((LONG)0x00000000L)
#define STATUS_ACCESS_VIOLATION_VAL     ((LONG)0xC0000005L)
#define STATUS_INVALID_HANDLE_VAL       ((LONG)0xC0000008L)
#define STATUS_INVALID_PARAMETER_VAL    ((LONG)0xC000000DL)
#define STATUS_ACCESS_DENIED_VAL        ((LONG)0xC0000022L)
#define STATUS_OBJECT_TYPE_MISMATCH_VAL ((LONG)0xC0000024L)
#define STATUS_NOT_SUPPORTED_VAL        ((LONG)0xC00000BBL)
#define STATUS_NOT_FOUND_VAL            ((LONG)0xC0000225L)

#define TEB_OFF_DESKTOP_INFO            0x820u
#define TEB_OFF_DESKTOP_BASE            0x828u
#define WND_OFF_SELF                    0x08u

#define CMD_OPEN_SHARED_RESOURCE        3u
#define CMD_RELEASE_RESOURCE            4u
#define CMD_OPEN_SHARED_HANDLE          9u
#define CMD_SET_BUFFER_PROPERTY         15u

#define MIL_TYPE_CAPTURE_CONTROLLER     0x13u
#define MIL_TYPE_REGION_GEOMETRY        0x80u
#define MIL_TYPE_VISUAL                 0xB5u

typedef ATOM (WINAPI *PFN_RegisterClassW)(const WNDCLASSW *);
typedef BOOL (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

typedef const BYTE *(WINAPI *PFN_NtUserMapDesktopObject)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionSetMaterialProperty)(uint64_t, uint64_t, HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionGetMaterialProperty)(uint64_t, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateSharedResourceHandle)(ULONG, HANDLE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateChannel)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyChannel)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionProcessChannelBatchBuffer)(ULONG, ULONG, ULONG *, BYTE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateSynchronizationObject)(HANDLE *);
typedef HRESULT (WINAPI *PFN_DCompositionCreateSurfaceHandle)(DWORD, void *, HANDLE *);

static uint64_t rd_u64(const void *p) {
    uint64_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static uintptr_t rd_ptr(const void *p) {
    uintptr_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static HANDLE rd_handle(const void *p) {
    uintptr_t v = 0;
    memcpy(&v, p, sizeof(v));
    return (HANDLE)v;
}

struct desktop_check {
    PFN_NtUserMapDesktopObject map;
    PFN_NtDCompositionGetMaterialProperty get;
    HWND hwnd;
    const BYTE *window;
    uintptr_t info, base;
    uint64_t key;
};

static DWORD WINAPI check_second_thread(void *param) {
    const struct desktop_check *ctx = param;
    const BYTE *teb = (const BYTE *)NtCurrentTeb();
    if (ctx->map(ctx->hwnd) != ctx->window ||
        rd_ptr(teb + TEB_OFF_DESKTOP_INFO) != ctx->info ||
        rd_ptr(teb + TEB_OFF_DESKTOP_BASE) != ctx->base) return 1;
    HANDLE h = NULL;
    if (ctx->get(ctx->key, &h) != STATUS_SUCCESS_VAL || !h || !CloseHandle(h)) return 2;
    return 0;
}

static void wr_u32(uint8_t *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static LONG run_batch(
    PFN_NtDCompositionProcessChannelBatchBuffer pBatch,
    ULONG ch_id,
    void *map,
    const uint32_t *words,
    size_t count
) {
    uint8_t *dst = (uint8_t *)map;
    for (size_t i = 0; i < count; ++i) {
        wr_u32(dst + i * 4u, words[i]);
    }
    ULONG proc = 0u;
    BYTE del = 0u;
    return pBatch(ch_id, (ULONG)(count * 4u), &proc, &del);
}

static LONG open_shared_on_channel(
    PFN_NtDCompositionProcessChannelBatchBuffer pBatch,
    ULONG ch_id,
    void *map,
    ULONG slot,
    HANDLE h_shared,
    ULONG mil_type,
    ULONG write_flag
) {
    uint32_t lo = (uint32_t)(uintptr_t)h_shared;
    uint32_t hi = (uint32_t)((uintptr_t)h_shared >> 32);
    const uint32_t w[] = {CMD_OPEN_SHARED_RESOURCE, slot, lo, hi, mil_type, write_flag};
    return run_batch(pBatch, ch_id, map, w, 6u);
}

static LONG release_on_channel(
    PFN_NtDCompositionProcessChannelBatchBuffer pBatch,
    ULONG ch_id,
    void *map,
    ULONG slot
) {
    const uint32_t w[] = {CMD_RELEASE_RESOURCE, slot};
    return run_batch(pBatch, ch_id, map, w, 2u);
}

int main(void) {
    CHECK(sizeof(void *) == 8 && sizeof(HANDLE) == 8 && sizeof(uint64_t) == 8);

    HMODULE user32 = LoadLibraryW(L"user32.dll");
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    CHECK(user32 && w32u && dcomp);
    CHECK(is_port_builtin(w32u) && is_port_builtin(dcomp));

    BIND(user32, RegisterClassW, PFN_RegisterClassW);
    BIND(user32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(user32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(user32, DestroyWindow, PFN_DestroyWindow);
    BIND(user32, DefWindowProcW, PFN_DefWindowProcW);

    BIND(w32u, NtUserMapDesktopObject, PFN_NtUserMapDesktopObject);
    BIND(w32u, NtDCompositionSetMaterialProperty, PFN_NtDCompositionSetMaterialProperty);
    BIND(w32u, NtDCompositionGetMaterialProperty, PFN_NtDCompositionGetMaterialProperty);
    BIND(w32u, NtDCompositionCreateSharedResourceHandle, PFN_NtDCompositionCreateSharedResourceHandle);
    BIND(w32u, NtDCompositionCreateChannel, PFN_NtDCompositionCreateChannel);
    BIND(w32u, NtDCompositionDestroyChannel, PFN_NtDCompositionDestroyChannel);
    BIND(w32u, NtDCompositionProcessChannelBatchBuffer, PFN_NtDCompositionProcessChannelBatchBuffer);
    BIND(w32u, NtDCompositionCreateSynchronizationObject, PFN_NtDCompositionCreateSynchronizationObject);

    BIND(dcomp, DCompositionCreateSurfaceHandle, PFN_DCompositionCreateSurfaceHandle);

    CHECK(pNtDCompositionSetMaterialProperty(0, 0x544001ULL, NULL) == STATUS_NOT_SUPPORTED_VAL);
    CHECK(pNtDCompositionGetMaterialProperty(0x544001ULL, NULL) == STATUS_NOT_FOUND_VAL);

    // 1. Create window + NtUserMapDesktopObject to publish TEB+0x820 (tagDESKTOPINFO)
    //    and TEB+0x828 (desktop heap base), then extract current 64-bit desktop ID.
    HINSTANCE inst = GetModuleHandleW(NULL);
    const WCHAR *cls_name = L"ZeroMaterial544Class";
    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = pDefWindowProcW;
    wc.hInstance = inst;
    wc.lpszClassName = cls_name;
    CHECK(pRegisterClassW(&wc) != 0);

    HWND hwnd = pCreateWindowExW(
        0, cls_name, L"zero_material544", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        16, 16, 160, 120, NULL, NULL, inst, NULL);
    CHECK(hwnd != NULL);

    const BYTE *p_wnd = pNtUserMapDesktopObject(hwnd);
    CHECK(p_wnd != NULL);
    uint64_t wnd_self = rd_u64(p_wnd + WND_OFF_SELF);
    CHECK(wnd_self != 0ULL);
    uintptr_t wnd_heap_base = (uintptr_t)p_wnd - (uintptr_t)wnd_self;
    CHECK(wnd_heap_base != 0u);

    const BYTE *teb = (const BYTE *)NtCurrentTeb();
    CHECK(teb != NULL);
    uintptr_t desk_info_va = rd_ptr(teb + TEB_OFF_DESKTOP_INFO);
    uintptr_t teb_heap_base = rd_ptr(teb + TEB_OFF_DESKTOP_BASE);
    CHECK(teb_heap_base != 0u && teb_heap_base == wnd_heap_base);
    CHECK(desk_info_va != 0u && desk_info_va >= teb_heap_base && desk_info_va < (uintptr_t)p_wnd);

    uint64_t desktop_id = rd_u64((const void *)desk_info_va);
    CHECK(desktop_id != 0ULL);
    MEMORY_BASIC_INFORMATION view;
    CHECK(VirtualQuery((void *)desk_info_va, &view, sizeof(view)) == sizeof(view));
    CHECK(view.Protect == PAGE_READONLY);

    // Guard / read-only pages for output probe tests.
    BYTE *pair = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *ro = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD old_prot = 0;
    CHECK(pair && ro);
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // Channels for real shared-resource handle consumption (like zero_share286.c).
    HANDLE ch1_h = NULL, ch2_h = NULL;
    SIZE_T sz1 = PAGE_STRIDE, sz2 = PAGE_STRIDE;
    void *map1 = NULL, *map2 = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch1_h, &sz1, &map1) == STATUS_SUCCESS_VAL && map1 != NULL);
    CHECK(pNtDCompositionCreateChannel(&ch2_h, &sz2, &map2) == STATUS_SUCCESS_VAL && map2 != NULL);
    ULONG ch1 = (ULONG)(uintptr_t)ch1_h;
    ULONG ch2 = (ULONG)(uintptr_t)ch2_h;

    // Keys sharing identical low 32 bits to verify full 64-bit key discrimination.
    const uint64_t key_lo = 0x0000000000544001ULL;
    const uint64_t key_hi = 0x8000544000544001ULL;
    const DWORD sentinel_err = 0x5440CAFEu;
    const HANDLE sentinel_h = (HANDLE)(uintptr_t)0xDEADBEEFCAFEBABEULL;

    // 2. Empty table lookups return STATUS_NOT_FOUND before probing out; NULL clear is a no-op.
    SetLastError(sentinel_err);
    HANDLE h_out = sentinel_h;
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, &h_out) == STATUS_NOT_FOUND_VAL);
    CHECK(h_out == sentinel_h);
    CHECK(pNtDCompositionGetMaterialProperty(key_hi, &h_out) == STATUS_NOT_FOUND_VAL);
    CHECK(h_out == sentinel_h);
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, NULL) == STATUS_NOT_FOUND_VAL);
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, (HANDLE *)(void *)(pair + PAGE_STRIDE)) == STATUS_NOT_FOUND_VAL);
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, NULL) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, &h_out) == STATUS_NOT_FOUND_VAL && h_out == sentinel_h);
    CHECK(GetLastError() == sentinel_err);

    // 3. Mismatched handles (invalid, Event, SyncObject type=3, SurfaceHandle) & wrong desktop ID.
    HANDLE h_vis = NULL;
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_VISUAL, &h_vis) == STATUS_SUCCESS_VAL && h_vis != NULL);

    HANDLE h_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(h_ev != NULL);
    HANDLE h_sync = NULL;
    CHECK(pNtDCompositionCreateSynchronizationObject(&h_sync) == STATUS_SUCCESS_VAL && h_sync != NULL);
    HANDLE h_surf = NULL;
    CHECK(pDCompositionCreateSurfaceHandle(3u, NULL, &h_surf) == S_OK && h_surf != NULL);

    SetLastError(sentinel_err);
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id ^ 1ULL, key_lo, h_vis) == STATUS_NOT_SUPPORTED_VAL);
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, (HANDLE)(uintptr_t)0xDEADBEEFULL) == STATUS_INVALID_HANDLE_VAL);
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, (HANDLE)(uintptr_t)~(uintptr_t)0) == STATUS_INVALID_HANDLE_VAL);
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, h_ev) == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, h_sync) == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, h_surf) == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, &h_out) == STATUS_NOT_FOUND_VAL && h_out == sentinel_h);
    CHECK(GetLastError() == sentinel_err);

    // 4. Store shared visual handle, close source handle, verify persistence & closed handle rejection.
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, h_vis) == STATUS_SUCCESS_VAL);
    // The client fields can be overwritten by the caller. Neither field is
    // authoritative for the kernel's current desktop lookup.
    uint64_t bogus_id = desktop_id ^ 1ULL;
    uintptr_t forged = (uintptr_t)&bogus_id;
    memcpy((void *)(teb + TEB_OFF_DESKTOP_INFO), &forged, sizeof(forged));
    memset((void *)(teb + TEB_OFF_DESKTOP_BASE), 0, sizeof(uintptr_t));
    CHECK(pNtDCompositionSetMaterialProperty(bogus_id, key_lo, NULL) == STATUS_NOT_SUPPORTED_VAL);
    HANDLE from_private = NULL;
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, &from_private) == STATUS_SUCCESS_VAL);
    CHECK(CloseHandle(from_private));
    CHECK(pNtUserMapDesktopObject(hwnd) == p_wnd);
    CHECK(rd_ptr(teb + TEB_OFF_DESKTOP_INFO) == desk_info_va);
    CHECK(rd_ptr(teb + TEB_OFF_DESKTOP_BASE) == teb_heap_base);
    HANDLE h_vis_closed = h_vis;
    CHECK(CloseHandle(h_vis));
    h_vis = NULL;

    SetLastError(sentinel_err);
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, h_vis_closed) == STATUS_INVALID_HANDLE_VAL);
    CHECK(pNtDCompositionGetMaterialProperty(key_hi, &h_out) == STATUS_NOT_FOUND_VAL && h_out == sentinel_h);
    CHECK(ImpersonateAnonymousToken(GetCurrentThread()));
    LONG denied = pNtDCompositionSetMaterialProperty(desktop_id, key_lo, NULL);
    CHECK(RevertToSelf());
    CHECK(denied == STATUS_ACCESS_DENIED_VAL);
    struct desktop_check ctx = { pNtUserMapDesktopObject, pNtDCompositionGetMaterialProperty,
                                 hwnd, p_wnd, desk_info_va, teb_heap_base, key_lo };
    HANDLE thread = CreateThread(NULL, 0, check_second_thread, &ctx, 0, NULL);
    CHECK(thread && WaitForSingleObject(thread, 10000) == WAIT_OBJECT_0);
    DWORD result = 0xff;
    CHECK(GetExitCodeThread(thread, &result) && result == 0);
    CHECK(CloseHandle(thread));
    SetLastError(sentinel_err);

    // 5. Guard & read-only output probes on populated key -> STATUS_ACCESS_VIOLATION without clobber.
    memset(pair + PAGE_STRIDE - 8u, 0xA5, 8u);
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, NULL) == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, (HANDLE *)(void *)(pair + PAGE_STRIDE)) == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, (HANDLE *)(void *)(pair + PAGE_STRIDE - 4u)) == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, (HANDLE *)(void *)(pair + PAGE_STRIDE - 1u)) == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, (HANDLE *)(void *)ro) == STATUS_ACCESS_VIOLATION_VAL);
    for (size_t i = 0; i < 8u; ++i) {
        CHECK(pair[PAGE_STRIDE - 8u + i] == 0xA5);
    }

    // Exact last 8 bytes before PAGE_NOACCESS succeeds.
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, (HANDLE *)(void *)(pair + PAGE_STRIDE - sizeof(HANDLE))) == STATUS_SUCCESS_VAL);
    HANDLE h_edge = rd_handle(pair + PAGE_STRIDE - sizeof(HANDLE));
    CHECK(h_edge != NULL);

    // 6. Odd +1 unaligned output with surrounding guard bytes + distinct fresh handles per Get.
    BYTE unaligned_buf[sizeof(HANDLE) + 2u];
    memset(unaligned_buf, 0x5A, sizeof(unaligned_buf));
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, (HANDLE *)(void *)(unaligned_buf + 1u)) == STATUS_SUCCESS_VAL);
    CHECK(unaligned_buf[0] == 0x5A && unaligned_buf[sizeof(unaligned_buf) - 1u] == 0x5A);
    HANDLE h_got1 = rd_handle(unaligned_buf + 1u);
    CHECK(h_got1 != NULL && h_got1 != h_edge);

    HANDLE h_got2 = NULL;
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, &h_got2) == STATUS_SUCCESS_VAL);
    CHECK(h_got2 != NULL && h_got2 != h_got1 && h_got2 != h_edge);
    CHECK(GetLastError() == sentinel_err);
    {
        HANDLE reduced = NULL, elevated = NULL;
        CHECK(!DuplicateHandle(GetCurrentProcess(), h_edge, GetCurrentProcess(),
                               &elevated, 3u, FALSE, 0));
        CHECK(GetLastError() == ERROR_ACCESS_DENIED && elevated == NULL);
        CHECK(DuplicateHandle(GetCurrentProcess(), h_edge, GetCurrentProcess(),
                              &reduced, 0, FALSE, 0));
        CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 1u, reduced, MIL_TYPE_VISUAL, 0u) == STATUS_ACCESS_DENIED_VAL);
        CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, reduced) == STATUS_ACCESS_DENIED_VAL);
        CHECK(CloseHandle(reduced));
        HANDLE duplicate = NULL;
        CHECK(DuplicateHandle(GetCurrentProcess(), h_edge, GetCurrentProcess(),
                              &duplicate, 0, FALSE, DUPLICATE_SAME_ACCESS));
        CHECK(duplicate && duplicate != h_edge);
        CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 1u, duplicate, MIL_TYPE_VISUAL, 1u) == STATUS_ACCESS_DENIED_VAL);
        CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 1u, duplicate, MIL_TYPE_VISUAL, 0u) == STATUS_SUCCESS_VAL);
        CHECK(CloseHandle(duplicate));
        CHECK(release_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 1u) == STATUS_SUCCESS_VAL);
    }

    // 7. Consume retrieved handles via channel cmd 3:
    //    - Retrieved handles are read-only (access=1): write open -> STATUS_ACCESS_DENIED.
    //    - Wrong MIL resource type -> STATUS_INVALID_PARAMETER.
    //    - Visual (0xb5) single-reader exclusivity proves h_got1 & h_got2 reference the same object.
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 1u, h_got1, MIL_TYPE_VISUAL, 1u) == STATUS_ACCESS_DENIED_VAL);
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 1u, h_got1, MIL_TYPE_REGION_GEOMETRY, 0u) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 1u, h_got1, MIL_TYPE_VISUAL, 0u) == STATUS_SUCCESS_VAL);
    {
        const uint32_t export_reader[] = {CMD_OPEN_SHARED_HANDLE, 1u, 0u, 0u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, export_reader, 4u) == STATUS_SUCCESS_VAL);
        HANDLE alias = rd_handle((BYTE *)map1 + 8u);
        CHECK(alias != NULL && alias != h_got1);
        CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, 1u, alias, MIL_TYPE_VISUAL, 1u) == STATUS_ACCESS_DENIED_VAL);
        CHECK(CloseHandle(alias));
    }
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, 1u, h_got2, MIL_TYPE_VISUAL, 0u) == STATUS_ACCESS_DENIED_VAL);
    CHECK(release_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 1u) == STATUS_SUCCESS_VAL);
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, 1u, h_got2, MIL_TYPE_VISUAL, 0u) == STATUS_SUCCESS_VAL);
    CHECK(release_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, 1u) == STATUS_SUCCESS_VAL);

    // 8. High 64-bit key (same low 32 bits as key_lo) stores an independent resource.
    HANDLE h_cap = NULL;
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_CAPTURE_CONTROLLER, &h_cap) == STATUS_SUCCESS_VAL && h_cap != NULL);
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_hi, h_cap) == STATUS_SUCCESS_VAL);
    CHECK(CloseHandle(h_cap));
    h_cap = NULL;

    HANDLE h_hi_got = NULL;
    CHECK(pNtDCompositionGetMaterialProperty(key_hi, &h_hi_got) == STATUS_SUCCESS_VAL && h_hi_got != NULL);
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 10u, h_hi_got, MIL_TYPE_VISUAL, 0u) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 10u, h_hi_got, MIL_TYPE_CAPTURE_CONTROLLER, 1u) == STATUS_ACCESS_DENIED_VAL);
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 10u, h_hi_got, MIL_TYPE_CAPTURE_CONTROLLER, 0u) == STATUS_SUCCESS_VAL);
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, 10u, h_hi_got, MIL_TYPE_CAPTURE_CONTROLLER, 0u) == STATUS_SUCCESS_VAL);
    {
        const uint32_t w_ro_buf[] = {CMD_SET_BUFFER_PROPERTY, 10u, 0u, 0u};
        CHECK(run_batch(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, w_ro_buf, 4u) == STATUS_INVALID_PARAMETER_VAL);
    }

    // 9. Failed Set on populated key preserves existing value; replacement swaps to new object
    //    without revoking previously retrieved handles.
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, h_ev) == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, h_sync) == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    {
        HANDLE h_still = NULL;
        CHECK(pNtDCompositionGetMaterialProperty(key_lo, &h_still) == STATUS_SUCCESS_VAL && h_still != NULL);
        CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 15u, h_still, MIL_TYPE_VISUAL, 0u) == STATUS_SUCCESS_VAL);
        CHECK(release_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 15u) == STATUS_SUCCESS_VAL);
        CHECK(CloseHandle(h_still));
    }

    HANDLE h_reg = NULL;
    CHECK(pNtDCompositionCreateSharedResourceHandle(MIL_TYPE_REGION_GEOMETRY, &h_reg) == STATUS_SUCCESS_VAL && h_reg != NULL);
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, h_reg) == STATUS_SUCCESS_VAL);
    CHECK(CloseHandle(h_reg));
    h_reg = NULL;

    HANDLE h_rep1 = NULL, h_rep2 = NULL;
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, &h_rep1) == STATUS_SUCCESS_VAL && h_rep1 != NULL);
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, &h_rep2) == STATUS_SUCCESS_VAL && h_rep2 != NULL && h_rep2 != h_rep1);

    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 20u, h_rep1, MIL_TYPE_VISUAL, 0u) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 20u, h_rep1, MIL_TYPE_REGION_GEOMETRY, 1u) == STATUS_ACCESS_DENIED_VAL);
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 20u, h_rep1, MIL_TYPE_REGION_GEOMETRY, 0u) == STATUS_SUCCESS_VAL);
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch2, map2, 20u, h_rep2, MIL_TYPE_REGION_GEOMETRY, 0u) == STATUS_SUCCESS_VAL);

    // Pre-replacement handle h_got1 still opens its original 0xb5 visual object.
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 21u, h_got1, MIL_TYPE_VISUAL, 0u) == STATUS_SUCCESS_VAL);
    CHECK(release_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 21u) == STATUS_SUCCESS_VAL);

    // 10. Clear via NULL removes only the targeted key without revoking existing handles.
    SetLastError(sentinel_err);
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, NULL) == STATUS_SUCCESS_VAL);
    h_out = sentinel_h;
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, &h_out) == STATUS_NOT_FOUND_VAL && h_out == sentinel_h);
    CHECK(pNtDCompositionGetMaterialProperty(key_lo, NULL) == STATUS_NOT_FOUND_VAL);
    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_lo, NULL) == STATUS_SUCCESS_VAL);
    CHECK(GetLastError() == sentinel_err);

    // Post-clear handle h_rep1 remains consumable; key_hi remains intact.
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 30u, h_rep1, MIL_TYPE_REGION_GEOMETRY, 0u) == STATUS_SUCCESS_VAL);

    HANDLE h_hi_after = NULL;
    CHECK(pNtDCompositionGetMaterialProperty(key_hi, &h_hi_after) == STATUS_SUCCESS_VAL && h_hi_after != NULL && h_hi_after != h_hi_got);
    CHECK(open_shared_on_channel(pNtDCompositionProcessChannelBatchBuffer, ch1, map1, 31u, h_hi_after, MIL_TYPE_CAPTURE_CONTROLLER, 0u) == STATUS_SUCCESS_VAL);

    CHECK(pNtDCompositionSetMaterialProperty(desktop_id, key_hi, NULL) == STATUS_SUCCESS_VAL);
    h_out = sentinel_h;
    CHECK(pNtDCompositionGetMaterialProperty(key_hi, &h_out) == STATUS_NOT_FOUND_VAL && h_out == sentinel_h);

    // Restoring protection cannot turn a forged shared ID into a new desktop.
    CHECK(VirtualProtect((void *)teb_heap_base, PAGE_STRIDE, PAGE_READWRITE, &old_prot));
    memcpy((void *)desk_info_va, &bogus_id, sizeof(bogus_id));
    CHECK(VirtualProtect((void *)teb_heap_base, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(pNtUserMapDesktopObject(hwnd) == NULL);
    CHECK(pNtDCompositionSetMaterialProperty(bogus_id, key_lo, NULL) == STATUS_NOT_SUPPORTED_VAL);

    CHECK(pNtDCompositionDestroyChannel(ch2_h) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionDestroyChannel(ch1_h) == STATUS_SUCCESS_VAL);
    CHECK(CloseHandle(h_hi_after));
    CHECK(CloseHandle(h_rep2));
    CHECK(CloseHandle(h_rep1));
    CHECK(CloseHandle(h_hi_got));
    CHECK(CloseHandle(h_got2));
    CHECK(CloseHandle(h_got1));
    CHECK(CloseHandle(h_edge));
    CHECK(CloseHandle(h_surf));
    CHECK(CloseHandle(h_sync));
    CHECK(CloseHandle(h_ev));
    CHECK(pDestroyWindow(hwnd));
    CHECK(pUnregisterClassW(cls_name, inst));
    CHECK(VirtualFree(ro, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));

    puts("PASS zero_material544");
    return 0;
}
