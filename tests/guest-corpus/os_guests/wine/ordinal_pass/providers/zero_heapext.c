#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>

typedef LONG NTSTATUS;
typedef NTSTATUS (WINAPI *fn_RtlExtendHeap)(HANDLE, ULONG, PVOID, SIZE_T);
typedef BOOL (WINAPI *fn_HeapExtend)(HANDLE, DWORD, PVOID, SIZE_T);
typedef VOID (WINAPI *fn_RtlProtectHeap)(HANDLE, BOOLEAN);
typedef HANDLE (WINAPI *fn_RtlCreateHeap)(ULONG, PVOID, SIZE_T, SIZE_T, PVOID, const void *);
typedef HANDLE (WINAPI *fn_RtlDestroyHeap)(HANDLE);
typedef PVOID (WINAPI *fn_RtlAllocateHeap)(HANDLE, ULONG, SIZE_T);
typedef BOOLEAN (WINAPI *fn_RtlGetUserInfoHeap)(HANDLE, ULONG, PVOID, PVOID *, ULONG *);
typedef BOOLEAN (WINAPI *fn_RtlSetUserValueHeap)(HANDLE, ULONG, PVOID, PVOID);

#define NT_STATUS_SUCCESS ((NTSTATUS)0x00000000L)
#define NT_STATUS_ACCESS_VIOLATION ((NTSTATUS)0xC0000005L)
#define NT_STATUS_INVALID_HANDLE ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER ((NTSTATUS)0xC000000DL)
#define NT_STATUS_CONFLICTING_ADDRESSES ((NTSTATUS)0xC0000018L)
#define NT_STATUS_NOT_SUPPORTED ((NTSTATUS)0xC00000BBL)

static int query_unaligned(const void *ptr, MEMORY_BASIC_INFORMATION *out) {
    BYTE raw[sizeof(MEMORY_BASIC_INFORMATION) + 2];
    memset(raw, 0xCC, sizeof(raw));
    CHECK(VirtualQuery(ptr, (PMEMORY_BASIC_INFORMATION)(raw + 1), sizeof(*out)) == sizeof(*out));
    CHECK(raw[0] == 0xCC && raw[sizeof(raw) - 1] == 0xCC);
    memcpy(out, raw + 1, sizeof(*out));
    return 0;
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    CHECK(nt && k32);

    fn_RtlExtendHeap pRtlExtendHeap = (fn_RtlExtendHeap)(void *)GetProcAddress(nt, "RtlExtendHeap");
    fn_RtlProtectHeap pRtlProtectHeap = (fn_RtlProtectHeap)(void *)GetProcAddress(nt, "RtlProtectHeap");
    fn_HeapExtend pHeapExtend = (fn_HeapExtend)(void *)GetProcAddress(k32, "HeapExtend");
    fn_RtlCreateHeap pRtlCreateHeap = (fn_RtlCreateHeap)(void *)GetProcAddress(nt, "RtlCreateHeap");
    fn_RtlDestroyHeap pRtlDestroyHeap = (fn_RtlDestroyHeap)(void *)GetProcAddress(nt, "RtlDestroyHeap");
    fn_RtlAllocateHeap pRtlAllocateHeap = (fn_RtlAllocateHeap)(void *)GetProcAddress(nt, "RtlAllocateHeap");
    fn_RtlGetUserInfoHeap pRtlGetUserInfoHeap = (fn_RtlGetUserInfoHeap)(void *)GetProcAddress(nt, "RtlGetUserInfoHeap");
    fn_RtlSetUserValueHeap pRtlSetUserValueHeap = (fn_RtlSetUserValueHeap)(void *)GetProcAddress(nt, "RtlSetUserValueHeap");
    CHECK(pRtlExtendHeap && pRtlProtectHeap && pHeapExtend);
    CHECK(pRtlCreateHeap && pRtlDestroyHeap && pRtlAllocateHeap && pRtlGetUserInfoHeap && pRtlSetUserValueHeap);

    /* 1. Private heap VM backing and RtlProtectHeap read-only / read-write transitions. */
    {
        HANDLE h = HeapCreate(0, 0, 0);
        CHECK(h != NULL);
        BYTE *p = (BYTE *)HeapAlloc(h, 0x100 | HEAP_ZERO_MEMORY, 128);
        CHECK(p != NULL);
        memset(p, 0xA5, 128);
        void *marker = (void *)(uintptr_t)0x12345678u;
        CHECK(pRtlSetUserValueHeap(h, 0, p, marker));

        MEMORY_BASIC_INFORMATION mbi;
        CHECK(query_unaligned(p, &mbi) == 0);
        CHECK(mbi.Type == MEM_PRIVATE && mbi.State == MEM_COMMIT && mbi.Protect == PAGE_READWRITE);
        CHECK(!IsBadReadPtr(p, 128) && !IsBadWritePtr(p, 128));

        pRtlProtectHeap(h, TRUE);
        CHECK(query_unaligned(p, &mbi) == 0);
        CHECK(mbi.State == MEM_COMMIT && mbi.Protect == PAGE_READONLY);
        CHECK(!IsBadReadPtr(p, 128) && IsBadWritePtr(p, 128));
        CHECK(p[0] == 0xA5 && p[127] == 0xA5);

        /* Read-only queries succeed; mutations fail cleanly without faulting. */
        CHECK(HeapSize(h, 0, p) == 128);
        CHECK(HeapValidate(h, 0, p));
        CHECK(HeapValidate(h, 0, NULL));
        void *uv = NULL;
        ULONG uf = 0;
        CHECK(pRtlGetUserInfoHeap(h, 0, p, &uv, &uf) && uv == marker);
        CHECK(HeapAlloc(h, 0, 32) == NULL);
        CHECK(HeapReAlloc(h, 0, p, 256) == NULL);
        CHECK(!HeapFree(h, 0, p));
        CHECK(!pRtlSetUserValueHeap(h, 0, p, NULL));

        /* Unprotect restores PAGE_READWRITE and mutations work again. */
        pRtlProtectHeap(h, FALSE);
        CHECK(query_unaligned(p, &mbi) == 0);
        CHECK(mbi.State == MEM_COMMIT && mbi.Protect == PAGE_READWRITE);
        CHECK(!IsBadWritePtr(p, 128));
        p[0] = 0x5A;
        BYTE *q = (BYTE *)HeapReAlloc(h, HEAP_ZERO_MEMORY, p, 256);
        CHECK(q != NULL && q[0] == 0x5A && q[200] == 0);
        CHECK(HeapFree(h, 0, q));

        /* Destroying a still-protected private heap cleanly unmaps owned segments. */
        void *r = HeapAlloc(h, 0, 64);
        CHECK(r != NULL);
        pRtlProtectHeap(h, TRUE);
        CHECK(query_unaligned(r, &mbi) == 0 && mbi.Protect == PAGE_READONLY);
        CHECK(HeapDestroy(h));
        CHECK(query_unaligned(r, &mbi) == 0 && mbi.State == MEM_FREE);
    }

    /* 2. RtlProtectHeap safety: process heap, invalid/destroyed handles, executable pages. */
    {
        HANDLE ph = GetProcessHeap();
        BYTE *pb = (BYTE *)HeapAlloc(ph, HEAP_ZERO_MEMORY, 64);
        CHECK(pb != NULL);
        pRtlProtectHeap(ph, TRUE);
        CHECK(!IsBadWritePtr(pb, 64));
        pb[0] = 0x33;
        void *pb2 = HeapAlloc(ph, 0, 32);
        CHECK(pb2 != NULL && HeapFree(ph, 0, pb2) && HeapFree(ph, 0, pb));
        pRtlProtectHeap(ph, FALSE);

        pRtlProtectHeap(NULL, TRUE);
        pRtlProtectHeap((HANDLE)(uintptr_t)0xdead0000u, TRUE);

        HANDLE h = HeapCreate(0, 0, 0);
        CHECK(h != NULL);
        void *p = HeapAlloc(h, 0, 64);
        CHECK(p != NULL);
        DWORD old = 0;
        MEMORY_BASIC_INFORMATION mbi;
        CHECK(VirtualProtect(p, 4096, PAGE_EXECUTE_READ, &old));
        CHECK(query_unaligned(p, &mbi) == 0 && mbi.Protect == PAGE_EXECUTE_READ);
        pRtlProtectHeap(h, TRUE);
        CHECK(query_unaligned(p, &mbi) == 0 && mbi.Protect == PAGE_EXECUTE_READ);
        pRtlProtectHeap(h, FALSE);
        CHECK(query_unaligned(p, &mbi) == 0 && mbi.Protect == PAGE_EXECUTE_READ);
        CHECK(VirtualProtect(p, 4096, PAGE_READWRITE, &old));
        CHECK(HeapDestroy(h));
        pRtlProtectHeap(h, TRUE);
    }

    /* 3. RtlExtendHeap / HeapExtend positive lifecycle, protection, and ownership preservation. */
    {
        MEMORY_BASIC_INFORMATION mbi;
        HANDLE h = pRtlCreateHeap(0, NULL, 0x10000, 0, NULL, NULL);
        CHECK(h != NULL);
        SIZE_T cap_before = HeapCompact(h, 0);
        CHECK(cap_before == 0x10000 - 16);

        void *a = pRtlAllocateHeap(h, HEAP_ZERO_MEMORY, 0xE000);
        CHECK(a != NULL);
        CHECK(pRtlAllocateHeap(h, 0, 0x8000) == NULL);

        SIZE_T ext_size = 0x20000;
        BYTE *ext_buf = (BYTE *)VirtualAlloc(NULL, ext_size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ext_buf != NULL);

        CHECK(pHeapExtend(h, 0, ext_buf, ext_size));
        CHECK(HeapCompact(h, 0) == cap_before - (0xE000 + 16) + ext_size);

        /* Duplicate / overlapping attach rejected on same and other heaps. */
        CHECK(pRtlExtendHeap(h, 0, ext_buf, ext_size) == NT_STATUS_CONFLICTING_ADDRESSES);
        CHECK(pRtlExtendHeap(h, 0, ext_buf + 0x1000, 0x1000) == NT_STATUS_CONFLICTING_ADDRESSES);
        HANDLE other = HeapCreate(0, 0, 0);
        CHECK(other != NULL);
        CHECK(!pHeapExtend(other, 0, ext_buf, ext_size));
        CHECK(HeapDestroy(other));

        /* Allocation exceeding original limit now lands inside [ext_buf, ext_buf + ext_size). */
        BYTE *b = (BYTE *)pRtlAllocateHeap(h, HEAP_ZERO_MEMORY, 0x8000);
        CHECK(b != NULL);
        CHECK((uintptr_t)b >= (uintptr_t)ext_buf && (uintptr_t)b + 0x8000 <= (uintptr_t)ext_buf + ext_size);
        memset(b, 0x7C, 0x8000);
        CHECK(HeapSize(h, 0, b) == 0x8000 && HeapValidate(h, 0, b));

        /* RtlProtectHeap covers both owned and user-extended segments; extend blocked while RO. */
        pRtlProtectHeap(h, TRUE);
        CHECK(query_unaligned(a, &mbi) == 0 && mbi.Protect == PAGE_READONLY);
        CHECK(query_unaligned(b, &mbi) == 0 && mbi.Protect == PAGE_READONLY);
        CHECK(IsBadWritePtr(b, 0x8000) && !IsBadReadPtr(b, 0x8000) && b[0] == 0x7C);

        BYTE *ext2 = (BYTE *)VirtualAlloc(NULL, 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ext2 != NULL);
        CHECK(pRtlExtendHeap(h, 0, ext2, 0x10000) == NT_STATUS_ACCESS_VIOLATION);

        pRtlProtectHeap(h, FALSE);
        CHECK(query_unaligned(a, &mbi) == 0 && mbi.Protect == PAGE_READWRITE);
        CHECK(query_unaligned(b, &mbi) == 0 && mbi.Protect == PAGE_READWRITE);
        CHECK(!IsBadWritePtr(b, 0x8000));
        CHECK(pRtlExtendHeap(h, 0, ext2, 0x10000) == NT_STATUS_SUCCESS);

        /* HeapDestroy unmaps owned segment `a` but keeps caller-owned `ext_buf`/`ext2` mapped. */
        CHECK(pRtlDestroyHeap(h) == NULL);
        CHECK(query_unaligned(a, &mbi) == 0 && mbi.State == MEM_FREE);
        CHECK(query_unaligned(ext_buf, &mbi) == 0 && mbi.State == MEM_COMMIT && mbi.Protect == PAGE_READWRITE);
        CHECK(query_unaligned(ext2, &mbi) == 0 && mbi.State == MEM_COMMIT);

        /* Re-attaching `ext_buf` to a new heap succeeds after destroying the previous owner. */
        HANDLE h2 = HeapCreate(0, 0, 0);
        CHECK(h2 != NULL);
        CHECK(pRtlExtendHeap(h2, 0, ext_buf, ext_size) == NT_STATUS_SUCCESS);
        BYTE *c = (BYTE *)HeapAlloc(h2, 0, 256);
        CHECK(c != NULL && (uintptr_t)c >= (uintptr_t)ext_buf && (uintptr_t)c + 256 <= (uintptr_t)ext_buf + ext_size);
        CHECK(HeapDestroy(h2));

        CHECK(VirtualFree(ext_buf, 0, MEM_RELEASE));
        CHECK(VirtualFree(ext2, 0, MEM_RELEASE));
    }

    /* 4. Negative validation for RtlExtendHeap and HeapExtend. */
    {
        HANDLE h = HeapCreate(0, 0, 0);
        BYTE *vm = (BYTE *)VirtualAlloc(NULL, 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(h && vm);

        CHECK(pRtlExtendHeap(NULL, 0, vm, 0x10000) == NT_STATUS_INVALID_HANDLE);
        CHECK(pRtlExtendHeap(GetProcessHeap(), 0, vm, 0x10000) == NT_STATUS_NOT_SUPPORTED);
        CHECK(!pHeapExtend(GetProcessHeap(), 0, vm, 0x10000) && GetLastError() == ERROR_NOT_SUPPORTED);
        CHECK(pRtlExtendHeap(h, 0x8000, vm, 0x10000) == NT_STATUS_INVALID_PARAMETER);
        CHECK(pRtlExtendHeap(h, 0, NULL, 0x10000) == NT_STATUS_INVALID_PARAMETER);
        CHECK(pRtlExtendHeap(h, 0, vm, 0) == NT_STATUS_INVALID_PARAMETER);
        CHECK(pRtlExtendHeap(h, 0, vm, 0x800) == NT_STATUS_INVALID_PARAMETER);
        CHECK(pRtlExtendHeap(h, 0, vm + 16, 0x1000) == NT_STATUS_INVALID_PARAMETER);

        BYTE stack_buf[8192];
        void *aligned_stack = (void *)(((uintptr_t)stack_buf + 0xfff) & ~(uintptr_t)0xfff);
        CHECK(pRtlExtendHeap(h, 0, aligned_stack, 0x1000) == NT_STATUS_INVALID_PARAMETER);

        void *reserved = VirtualAlloc(NULL, 0x10000, MEM_RESERVE, PAGE_READWRITE);
        CHECK(reserved && pRtlExtendHeap(h, 0, reserved, 0x10000) == NT_STATUS_INVALID_PARAMETER);
        CHECK(VirtualFree(reserved, 0, MEM_RELEASE));

        void *exec_rw = VirtualAlloc(NULL, 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
        CHECK(exec_rw && pRtlExtendHeap(h, 0, exec_rw, 0x10000) == NT_STATUS_INVALID_PARAMETER);
        CHECK(VirtualFree(exec_rw, 0, MEM_RELEASE));

        DWORD old = 0;
        CHECK(VirtualProtect(vm, 0x10000, PAGE_READONLY, &old));
        CHECK(pRtlExtendHeap(h, 0, vm, 0x10000) == NT_STATUS_INVALID_PARAMETER);
        CHECK(VirtualProtect(vm, 0x10000, PAGE_READWRITE, &old));

        CHECK(HeapDestroy(h));
        CHECK(!pHeapExtend(h, 0, vm, 0x10000) && GetLastError() == ERROR_INVALID_HANDLE);
        CHECK(VirtualFree(vm, 0, MEM_RELEASE));
    }

    puts("PASS zero_heapext");
    return 0;
}
