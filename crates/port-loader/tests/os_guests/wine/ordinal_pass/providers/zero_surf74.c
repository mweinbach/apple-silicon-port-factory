// Verified Win64 dynamic guest test for win32u!NtValidateCompositionSurfaceHandle
// backed by win32u/surf74.rs.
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
#define NT_STATUS_ACCESS_DENIED        ((NTSTATUS)0xC0000022L)
#define NT_STATUS_OBJECT_TYPE_MISMATCH ((NTSTATUS)0xC0000024L)

#define SURF74_COMPOSITIONOBJECT_READ       0x0001u
#define SURF74_COMPOSITIONOBJECT_WRITE      0x0002u
#define SURF74_COMPOSITIONOBJECT_ALL_ACCESS 0x0003u
#define SURF74_SENTINEL_LUID                0xFEEDFACECAFEBABEULL

typedef NTSTATUS (WINAPI *CreateSurfaceHandleFn)(INT_PTR, DWORD, HANDLE *);
typedef NTSTATUS (WINAPI *DupHandleToProcFn)(HANDLE, INT32, HANDLE *);
typedef NTSTATUS (WINAPI *ValidateSurfaceHandleFn)(HANDLE, UINT64 *);
typedef HRESULT  (WINAPI *DCompCreateSurfaceHandleFn)(DWORD, const void *, HANDLE *);
typedef HRESULT  (WINAPI *DCompCreateDeviceFn)(void *, const GUID *, void **);
typedef ULONG    (WINAPI *ComReleaseFn)(void *);
typedef HRESULT  (WINAPI *DevCreateSurfaceFromHandleFn)(void *, HANDLE, void **);

static const GUID kIID_IDCompositionDevice = {
    0xc37ea93a, 0xe7aa, 0x450d,
    { 0xb1, 0x6f, 0x97, 0x46, 0xcb, 0x04, 0x07, 0xf3 }
};

static uint64_t rd_u64(const unsigned char *p) {
    uint64_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_u64(unsigned char *p, uint64_t v) {
    memcpy(p, &v, sizeof(v));
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    CHECK(w32u != NULL && dcomp != NULL);

    BIND(w32u, NtCreateCompositionSurfaceHandle, CreateSurfaceHandleFn);
    BIND(w32u, NtDCompositionDuplicateHandleToProcess, DupHandleToProcFn);
    BIND(w32u, NtValidateCompositionSurfaceHandle, ValidateSurfaceHandleFn);
    BIND(dcomp, DCompositionCreateSurfaceHandle, DCompCreateSurfaceHandleFn);
    BIND(dcomp, DCompositionCreateDevice, DCompCreateDeviceFn);

    HANDLE h_read = NULL;
    HANDLE h_all = NULL;
    HANDLE h_dcomp = NULL;
    HANDLE h_write_nt = NULL;
    HANDLE h_write_dcomp = NULL;

    CHECK(pNtCreateCompositionSurfaceHandle(0, SURF74_COMPOSITIONOBJECT_READ, &h_read) == NT_STATUS_SUCCESS);
    CHECK(pNtCreateCompositionSurfaceHandle(0, SURF74_COMPOSITIONOBJECT_ALL_ACCESS, &h_all) == NT_STATUS_SUCCESS);
    CHECK(pDCompositionCreateSurfaceHandle(SURF74_COMPOSITIONOBJECT_ALL_ACCESS, NULL, &h_dcomp) == S_OK);
    CHECK(pNtCreateCompositionSurfaceHandle(0, SURF74_COMPOSITIONOBJECT_WRITE, &h_write_nt) == NT_STATUS_SUCCESS);
    CHECK(pDCompositionCreateSurfaceHandle(SURF74_COMPOSITIONOBJECT_WRITE, NULL, &h_write_dcomp) == S_OK);
    CHECK(h_read && h_all && h_dcomp && h_write_nt && h_write_dcomp);

    unsigned char guard[10];
    memset(guard, 0xA5, sizeof(guard));
    UINT64 *unaligned_out = (UINT64 *)(guard + 1);

    // 1. Positive path: distinct non-zero LUIDs on unaligned output across both
    //    win32u and dcomp surface-handle producers, preserving TEB LastError.
    SetLastError(0x74001357u);

    wr_u64(guard + 1, SURF74_SENTINEL_LUID);
    CHECK(pNtValidateCompositionSurfaceHandle(h_read, unaligned_out) == NT_STATUS_SUCCESS);
    uint64_t luid_read = rd_u64(guard + 1);
    CHECK(luid_read != 0ULL);

    wr_u64(guard + 1, SURF74_SENTINEL_LUID);
    CHECK(pNtValidateCompositionSurfaceHandle(h_all, unaligned_out) == NT_STATUS_SUCCESS);
    uint64_t luid_all = rd_u64(guard + 1);
    CHECK(luid_all != 0ULL && luid_all != luid_read);

    wr_u64(guard + 1, SURF74_SENTINEL_LUID);
    CHECK(pNtValidateCompositionSurfaceHandle(h_dcomp, unaligned_out) == NT_STATUS_SUCCESS);
    uint64_t luid_dcomp = rd_u64(guard + 1);
    CHECK(luid_dcomp != 0ULL && luid_dcomp != luid_read && luid_dcomp != luid_all);
    CHECK(guard[0] == 0xA5 && guard[9] == 0xA5);
    CHECK(GetLastError() == 0x74001357u);

    // 2. Duplicated aliases share exact surface LUID and outlive the original handle.
    HANDLE alias_dcomp = NULL;
    HANDLE alias_win32 = NULL;
    DWORD pid = GetCurrentProcessId();
    CHECK(pNtDCompositionDuplicateHandleToProcess(h_all, (INT32)pid, &alias_dcomp) == NT_STATUS_SUCCESS);
    CHECK(DuplicateHandle(
        GetCurrentProcess(),
        h_all,
        GetCurrentProcess(),
        &alias_win32,
        0,
        FALSE,
        DUPLICATE_SAME_ACCESS
    ));
    CHECK(alias_dcomp && alias_win32 && alias_dcomp != h_all && alias_win32 != h_all && alias_dcomp != alias_win32);

    SetLastError(0x74001358u);
    wr_u64(guard + 1, SURF74_SENTINEL_LUID);
    CHECK(pNtValidateCompositionSurfaceHandle(alias_dcomp, unaligned_out) == NT_STATUS_SUCCESS);
    CHECK(rd_u64(guard + 1) == luid_all);

    wr_u64(guard + 1, SURF74_SENTINEL_LUID);
    CHECK(pNtValidateCompositionSurfaceHandle(alias_win32, unaligned_out) == NT_STATUS_SUCCESS);
    CHECK(rd_u64(guard + 1) == luid_all);
    CHECK(GetLastError() == 0x74001358u);

    // Interop with IDCompositionDevice::CreateSurfaceFromHandle (vtable slot 10).
    void *dev = NULL;
    CHECK(pDCompositionCreateDevice(NULL, &kIID_IDCompositionDevice, &dev) == S_OK && dev != NULL);
    void **dev_vtbl = *(void ***)dev;
    ComReleaseFn dev_release = (ComReleaseFn)dev_vtbl[2];
    DevCreateSurfaceFromHandleFn create_from_handle = (DevCreateSurfaceFromHandleFn)dev_vtbl[10];
    void *com_surf = NULL;
    CHECK(create_from_handle(dev, alias_dcomp, &com_surf) == S_OK && com_surf != NULL);
    void **surf_vtbl = *(void ***)com_surf;
    ComReleaseFn surf_release = (ComReleaseFn)surf_vtbl[2];
    surf_release(com_surf);
    dev_release(dev);

    // Closing the original handle invalidates only h_all; aliases remain valid.
    CHECK(CloseHandle(h_all));
    SetLastError(0x74001359u);
    wr_u64(guard + 1, SURF74_SENTINEL_LUID);
    CHECK(pNtValidateCompositionSurfaceHandle(h_all, unaligned_out) == NT_STATUS_INVALID_HANDLE);
    CHECK(rd_u64(guard + 1) == 0ULL);

    wr_u64(guard + 1, SURF74_SENTINEL_LUID);
    CHECK(pNtValidateCompositionSurfaceHandle(alias_dcomp, unaligned_out) == NT_STATUS_SUCCESS);
    CHECK(rd_u64(guard + 1) == luid_all);

    wr_u64(guard + 1, SURF74_SENTINEL_LUID);
    CHECK(pNtValidateCompositionSurfaceHandle(alias_win32, unaligned_out) == NT_STATUS_SUCCESS);
    CHECK(rd_u64(guard + 1) == luid_all);
    CHECK(GetLastError() == 0x74001359u);

    // 3. Negative access, type, handle, NULL, and unwritable-pointer checks.
    HANDLE ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(ev != NULL);

    SetLastError(0x74002468u);

    wr_u64(guard + 1, SURF74_SENTINEL_LUID);
    CHECK(pNtValidateCompositionSurfaceHandle(h_write_nt, unaligned_out) == NT_STATUS_ACCESS_DENIED);
    CHECK(rd_u64(guard + 1) == 0ULL);

    wr_u64(guard + 1, SURF74_SENTINEL_LUID);
    CHECK(pNtValidateCompositionSurfaceHandle(h_write_dcomp, unaligned_out) == NT_STATUS_ACCESS_DENIED);
    CHECK(rd_u64(guard + 1) == 0ULL);

    // Foreign kernel object -> STATUS_OBJECT_TYPE_MISMATCH + zeroed output.
    wr_u64(guard + 1, SURF74_SENTINEL_LUID);
    CHECK(pNtValidateCompositionSurfaceHandle(ev, unaligned_out) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(rd_u64(guard + 1) == 0ULL);

    // Invalid handles -> STATUS_INVALID_HANDLE + zeroed output.
    HANDLE bad_handles[4] = {
        NULL,
        INVALID_HANDLE_VALUE,
        (HANDLE)(LONG_PTR)-2,
        (HANDLE)(ULONG_PTR)0x77776660u
    };
    for (size_t i = 0; i < 4; ++i) {
        wr_u64(guard + 1, SURF74_SENTINEL_LUID);
        CHECK(pNtValidateCompositionSurfaceHandle(bad_handles[i], unaligned_out) == NT_STATUS_INVALID_HANDLE);
        CHECK(rd_u64(guard + 1) == 0ULL);
    }
    CHECK(guard[0] == 0xA5 && guard[9] == 0xA5);

    // NULL output pointer overrides handle status with STATUS_INVALID_PARAMETER.
    CHECK(pNtValidateCompositionSurfaceHandle(alias_dcomp, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtValidateCompositionSurfaceHandle(h_write_nt, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtValidateCompositionSurfaceHandle(ev, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtValidateCompositionSurfaceHandle(NULL, NULL) == NT_STATUS_INVALID_PARAMETER);

    // Low unwritable output pointer overrides handle status with STATUS_ACCESS_VIOLATION.
    CHECK(pNtValidateCompositionSurfaceHandle(alias_dcomp, (UINT64 *)(ULONG_PTR)0x10u) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtValidateCompositionSurfaceHandle(NULL, (UINT64 *)(ULONG_PTR)0x10u) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(GetLastError() == 0x74002468u);

    // Real read-only and no-access guest pages plus cross-page RW->RO straddle.
    unsigned char *pages = (unsigned char *)VirtualAlloc(
        NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    unsigned char *ro_page = pages + 0x4000;
    wr_u64(ro_page, SURF74_SENTINEL_LUID);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 0x1000, PAGE_READONLY, &old_prot));

    SetLastError(0x74002469u);
    CHECK(pNtValidateCompositionSurfaceHandle(alias_dcomp, (UINT64 *)ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pNtValidateCompositionSurfaceHandle(NULL, (UINT64 *)ro_page) == NT_STATUS_ACCESS_VIOLATION);

    // 8-byte write straddling RW page -> RO page must fail without partial write.
    uint32_t low_sentinel = 0x11223344u;
    memcpy(ro_page - 4, &low_sentinel, sizeof(low_sentinel));
    CHECK(pNtValidateCompositionSurfaceHandle(alias_dcomp, (UINT64 *)(ro_page - 4)) == NT_STATUS_ACCESS_VIOLATION);
    uint32_t low_after = 0;
    memcpy(&low_after, ro_page - 4, sizeof(low_after));
    CHECK(low_after == low_sentinel);
    CHECK(rd_u64(ro_page) == SURF74_SENTINEL_LUID);
    CHECK(GetLastError() == 0x74002469u);

    CHECK(VirtualProtect(ro_page, 0x1000, PAGE_NOACCESS, &old_prot));
    SetLastError(0x7400246Au);
    CHECK(pNtValidateCompositionSurfaceHandle(alias_dcomp, (UINT64 *)ro_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(GetLastError() == 0x7400246Au);

    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    CHECK(CloseHandle(ev));
    CHECK(CloseHandle(alias_dcomp));
    CHECK(CloseHandle(alias_win32));
    CHECK(CloseHandle(h_read));
    CHECK(CloseHandle(h_dcomp));
    CHECK(CloseHandle(h_write_nt));
    CHECK(CloseHandle(h_write_dcomp));

    puts("PASS zero_surf74");
    return 0;
}
