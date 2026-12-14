#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

typedef struct heap_usage_entry_w64 {
    struct heap_usage_entry_w64 *lpNext;
    PVOID lpAddress;
    SIZE_T dwBytes;
    USHORT AllocatorBackTraceIndex;
    USHORT TagIndex;
    DWORD Pad;
} HEAP_USAGE_ENTRY_W64;

typedef struct heap_usage_w64 {
    DWORD cb;
    DWORD Pad;
    SIZE_T cbAllocated;
    SIZE_T cbCommitted;
    SIZE_T cbReserved;
    SIZE_T cbMaxReserve;
    HEAP_USAGE_ENTRY_W64 *lpEntries;
    HEAP_USAGE_ENTRY_W64 *lpAddedEntries;
    HEAP_USAGE_ENTRY_W64 *lpRemovedEntries;
    ULONG_PTR Reserved[8];
} HEAP_USAGE_W64;

typedef BOOL (WINAPI *fn_HeapUsage)(HANDLE, DWORD, BOOL, BOOL, HEAP_USAGE_W64 *);
typedef BOOL (WINAPI *fn_HeapExtend)(HANDLE, DWORD, PVOID, SIZE_T);
typedef VOID (WINAPI *fn_RtlProtectHeap)(HANDLE, BOOLEAN);

static int query_mbi_unaligned(const void *ptr, MEMORY_BASIC_INFORMATION *out) {
    BYTE raw[sizeof(MEMORY_BASIC_INFORMATION) + 2];
    memset(raw, 0xCC, sizeof(raw));
    CHECK(VirtualQuery(ptr, (PMEMORY_BASIC_INFORMATION)(raw + 1), sizeof(*out)) == sizeof(*out));
    CHECK(raw[0] == 0xCC && raw[sizeof(raw) - 1] == 0xCC);
    memcpy(out, raw + 1, sizeof(*out));
    return 0;
}

static size_t count_and_find(const HEAP_USAGE_ENTRY_W64 *head, const void *addr, SIZE_T bytes, int *found) {
    size_t count = 0;
    *found = 0;
    for (const HEAP_USAGE_ENTRY_W64 *cur = head; cur != NULL; cur = cur->lpNext) {
        CHECK(cur->AllocatorBackTraceIndex == 0 && cur->TagIndex == 0);
        if (cur->lpAddress == addr && cur->dwBytes == bytes) {
            *found = 1;
        }
        count++;
        CHECK(count < 1024);
    }
    return count;
}

int main(void) {
    CHECK(sizeof(HEAP_USAGE_ENTRY_W64) == 32);
    CHECK(offsetof(HEAP_USAGE_ENTRY_W64, lpAddress) == 8);
    CHECK(offsetof(HEAP_USAGE_ENTRY_W64, dwBytes) == 16);
    CHECK(offsetof(HEAP_USAGE_ENTRY_W64, TagIndex) == 26);
    CHECK(sizeof(HEAP_USAGE_W64) == 128);
    CHECK(offsetof(HEAP_USAGE_W64, cbAllocated) == 8);
    CHECK(offsetof(HEAP_USAGE_W64, lpEntries) == 40);
    CHECK(offsetof(HEAP_USAGE_W64, lpAddedEntries) == 48);
    CHECK(offsetof(HEAP_USAGE_W64, lpRemovedEntries) == 56);
    CHECK(offsetof(HEAP_USAGE_W64, Reserved) == 64);

    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(k32 && nt);

    fn_HeapUsage pHeapUsage = (fn_HeapUsage)(void *)GetProcAddress(k32, "HeapUsage");
    fn_HeapExtend pHeapExtend = (fn_HeapExtend)(void *)GetProcAddress(k32, "HeapExtend");
    fn_RtlProtectHeap pRtlProtectHeap = (fn_RtlProtectHeap)(void *)GetProcAddress(nt, "RtlProtectHeap");
    CHECK(pHeapUsage && pHeapExtend && pRtlProtectHeap);

    /* 1. Positive private-heap lifecycle using an unaligned HEAP_USAGE buffer. */
    {
        HANDLE h = HeapCreate(0, 0, 0);
        CHECK(h != NULL);

        BYTE raw[sizeof(HEAP_USAGE_W64) + 2];
        memset(raw, 0xAA, sizeof(raw));
        raw[0] = 0xCC;
        raw[sizeof(raw) - 1] = 0xCC;
        HEAP_USAGE_W64 *odd = (HEAP_USAGE_W64 *)(void *)(raw + 1);
        DWORD cb = (DWORD)sizeof(HEAP_USAGE_W64);
        memcpy(raw + 1, &cb, sizeof(cb));

        /* Empty private heap: bFirstCall zeroes fields and returns FALSE + ERROR_SUCCESS. */
        SetLastError(ERROR_INVALID_DATA);
        CHECK(!pHeapUsage(h, 0, TRUE, FALSE, odd));
        CHECK(GetLastError() == ERROR_SUCCESS);
        HEAP_USAGE_W64 u;
        memcpy(&u, raw + 1, sizeof(u));
        CHECK(u.cb == sizeof(u) && u.cbAllocated == 0 && u.cbCommitted == 0);
        CHECK(u.lpEntries == NULL && u.lpAddedEntries == NULL && u.lpRemovedEntries == NULL);
        CHECK(u.Reserved[0] == 0);

        /* Allocate two blocks: continuation call reports both as added and returns TRUE. */
        void *a = HeapAlloc(h, HEAP_ZERO_MEMORY, 64);
        void *b = HeapAlloc(h, HEAP_ZERO_MEMORY, 128);
        CHECK(a && b);

        CHECK(pHeapUsage(h, 0, FALSE, FALSE, odd));
        memcpy(&u, raw + 1, sizeof(u));
        CHECK(u.cbAllocated == 192 && u.cbCommitted >= 192);
        CHECK(u.cbReserved >= u.cbCommitted && u.cbMaxReserve >= u.cbReserved);
        CHECK(u.lpEntries != NULL && u.lpAddedEntries != NULL && u.lpRemovedEntries == NULL);
        CHECK(u.Reserved[0] != 0 && u.Reserved[1] >= u.Reserved[2] && u.Reserved[2] > 0);

        MEMORY_BASIC_INFORMATION mbi;
        CHECK(query_mbi_unaligned(u.lpEntries, &mbi) == 0);
        CHECK(mbi.Type == MEM_PRIVATE && mbi.State == MEM_COMMIT && mbi.Protect == PAGE_READWRITE);

        int fa = 0, fb = 0;
        CHECK(count_and_find(u.lpEntries, a, 64, &fa) == 2 && fa);
        CHECK(count_and_find(u.lpEntries, b, 128, &fb) == 2 && fb);
        CHECK(count_and_find(u.lpAddedEntries, a, 64, &fa) == 2 && fa);
        CHECK(count_and_find(u.lpAddedEntries, b, 128, &fb) == 2 && fb);

        /* Poll with no changes: FALSE + ERROR_SUCCESS, live entries preserved, deltas NULL. */
        SetLastError(ERROR_INVALID_DATA);
        CHECK(!pHeapUsage(h, 0, FALSE, FALSE, odd));
        CHECK(GetLastError() == ERROR_SUCCESS);
        memcpy(&u, raw + 1, sizeof(u));
        CHECK(u.cbAllocated == 192 && u.lpEntries != NULL);
        CHECK(u.lpAddedEntries == NULL && u.lpRemovedEntries == NULL);
        CHECK(count_and_find(u.lpEntries, a, 64, &fa) == 2 && fa);

        /* Free `a`, shrink `b` in-place to 48, allocate `c` (256 bytes). */
        CHECK(HeapFree(h, 0, a));
        CHECK(HeapReAlloc(h, HEAP_REALLOC_IN_PLACE_ONLY, b, 48) == b);
        void *c = HeapAlloc(h, 0, 256);
        CHECK(c != NULL);

        CHECK(pHeapUsage(h, 0, FALSE, FALSE, odd));
        memcpy(&u, raw + 1, sizeof(u));
        CHECK(u.cbAllocated == 304);
        int fc = 0, fb_old = 0, fb_new = 0;
        CHECK(count_and_find(u.lpEntries, b, 48, &fb_new) == 2 && fb_new);
        CHECK(count_and_find(u.lpEntries, c, 256, &fc) == 2 && fc);
        CHECK(count_and_find(u.lpAddedEntries, b, 48, &fb_new) == 2 && fb_new);
        CHECK(count_and_find(u.lpAddedEntries, c, 256, &fc) == 2 && fc);
        CHECK(count_and_find(u.lpRemovedEntries, a, 64, &fa) == 2 && fa);
        CHECK(count_and_find(u.lpRemovedEntries, b, 128, &fb_old) == 2 && fb_old);

        /* Read-only protected private heap remains queryable with HEAP_NO_SERIALIZE. */
        pRtlProtectHeap(h, TRUE);
        CHECK(!pHeapUsage(h, HEAP_NO_SERIALIZE, FALSE, FALSE, odd));
        CHECK(GetLastError() == ERROR_SUCCESS);
        memcpy(&u, raw + 1, sizeof(u));
        CHECK(u.cbAllocated == 304);
        pRtlProtectHeap(h, FALSE);

        /* HeapExtend increases cbReserved cleanly. */
        SIZE_T reserved_before = u.cbReserved;
        void *ext = VirtualAlloc(NULL, 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ext != NULL && pHeapExtend(h, 0, ext, 0x10000));
        CHECK(!pHeapUsage(h, 0, FALSE, FALSE, odd));
        CHECK(GetLastError() == ERROR_SUCCESS);
        memcpy(&u, raw + 1, sizeof(u));
        CHECK(u.cbReserved >= reserved_before + 0x10000);

        /* Free all blocks: first poll reports removals (TRUE), second settles (FALSE + freed). */
        CHECK(HeapFree(h, 0, b) && HeapFree(h, 0, c));
        CHECK(pHeapUsage(h, 0, FALSE, FALSE, odd));
        memcpy(&u, raw + 1, sizeof(u));
        CHECK(u.cbAllocated == 0 && u.lpEntries == NULL && u.lpAddedEntries == NULL);
        CHECK(count_and_find(u.lpRemovedEntries, b, 48, &fb_new) == 2 && fb_new);
        CHECK(count_and_find(u.lpRemovedEntries, c, 256, &fc) == 2 && fc);
        const void *removed_buf = u.lpRemovedEntries;

        CHECK(!pHeapUsage(h, 0, FALSE, FALSE, odd));
        CHECK(GetLastError() == ERROR_SUCCESS);
        memcpy(&u, raw + 1, sizeof(u));
        CHECK(u.lpEntries == NULL && u.lpAddedEntries == NULL && u.lpRemovedEntries == NULL);
        CHECK(u.Reserved[0] == 0);
        CHECK(query_mbi_unaligned(removed_buf, &mbi) == 0 && mbi.State == MEM_FREE);

        /* HEAP_USAGE_FREE_BUFFER (0x08) in dwFlags is masked off when bLastCall == FALSE. */
        void *d = HeapAlloc(h, 0, 32);
        CHECK(d != NULL);
        CHECK(pHeapUsage(h, HEAP_ZERO_MEMORY, TRUE, FALSE, odd));
        memcpy(&u, raw + 1, sizeof(u));
        int fd = 0;
        CHECK(u.cbAllocated == 32 && count_and_find(u.lpEntries, d, 32, &fd) == 1 && fd);
        const void *entries_buf = u.lpEntries;

        /* bLastCall = TRUE frees the VM entry buffer and clears pointers/Reserved. */
        CHECK(!pHeapUsage(h, 0, FALSE, TRUE, odd));
        CHECK(GetLastError() == ERROR_SUCCESS);
        memcpy(&u, raw + 1, sizeof(u));
        CHECK(u.cbAllocated == 32 && u.lpEntries == NULL && u.lpAddedEntries == NULL && u.lpRemovedEntries == NULL);
        CHECK(u.Reserved[0] == 0);
        CHECK(query_mbi_unaligned(entries_buf, &mbi) == 0 && mbi.State == MEM_FREE);

        CHECK(raw[0] == 0xCC && raw[sizeof(raw) - 1] == 0xCC);
        CHECK(HeapDestroy(h));
        CHECK(VirtualFree(ext, 0, MEM_RELEASE));
    }

    /* 2. Process heap reports aggregate byte totals with null entry chains. */
    {
        HANDLE ph = GetProcessHeap();
        void *pb = HeapAlloc(ph, 0, 4096);
        CHECK(pb != NULL);
        HEAP_USAGE_W64 u;
        memset(&u, 0, sizeof(u));
        u.cb = (DWORD)sizeof(u);
        SetLastError(ERROR_INVALID_DATA);
        CHECK(!pHeapUsage(ph, 0, TRUE, FALSE, &u));
        CHECK(GetLastError() == ERROR_SUCCESS);
        CHECK(u.cbAllocated >= 4096 && u.cbCommitted >= u.cbAllocated);
        CHECK(u.lpEntries == NULL && u.lpAddedEntries == NULL && u.lpRemovedEntries == NULL);
        CHECK(HeapFree(ph, 0, pb));
    }

    /* 3. Negative validation and hostile Reserved/VM-protection checks. */
    {
        HANDLE h = HeapCreate(0, 0, 0);
        CHECK(h != NULL);
        void *p = HeapAlloc(h, 0, 64);
        CHECK(p != NULL);

        CHECK(!pHeapUsage(h, 0, TRUE, FALSE, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);

        HEAP_USAGE_W64 u;
        memset(&u, 0, sizeof(u));
        DWORD bad_cbs[] = { 0, 40, 127, 129 };
        for (size_t i = 0; i < sizeof(bad_cbs) / sizeof(bad_cbs[0]); i++) {
            u.cb = bad_cbs[i];
            CHECK(!pHeapUsage(h, 0, TRUE, FALSE, &u) && GetLastError() == ERROR_INVALID_PARAMETER);
        }

        u.cb = (DWORD)sizeof(u);
        CHECK(!pHeapUsage(h, 0, TRUE, TRUE, &u) && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!pHeapUsage(h, 0, 2, 1, &u) && GetLastError() == ERROR_INVALID_PARAMETER);

        CHECK(!pHeapUsage(NULL, 0, TRUE, FALSE, &u) && GetLastError() == ERROR_INVALID_HANDLE);
        CHECK(!pHeapUsage((HANDLE)(uintptr_t)0xdead0000u, 0, TRUE, FALSE, &u) &&
              GetLastError() == ERROR_INVALID_HANDLE);

        /* Read-only / PAGE_NOACCESS output buffer returns ERROR_NOACCESS. */
        BYTE *page = (BYTE *)VirtualAlloc(NULL, 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(page != NULL);
        DWORD cb = (DWORD)sizeof(HEAP_USAGE_W64);
        memcpy(page, &cb, sizeof(cb));
        DWORD old = 0;
        CHECK(VirtualProtect(page, 4096, PAGE_READONLY, &old));
        CHECK(!pHeapUsage(h, 0, TRUE, FALSE, (HEAP_USAGE_W64 *)(void *)page) &&
              GetLastError() == ERROR_NOACCESS);
        CHECK(VirtualProtect(page, 4096, PAGE_NOACCESS, &old));
        CHECK(!pHeapUsage(h, 0, TRUE, FALSE, (HEAP_USAGE_W64 *)(void *)page) &&
              GetLastError() == ERROR_NOACCESS);
        CHECK(VirtualProtect(page, 4096, PAGE_READWRITE, &old));

        /* Forged Reserved pointing at caller's VirtualAlloc must never unmap it. */
        memset(&u, 0, sizeof(u));
        u.cb = (DWORD)sizeof(u);
        u.Reserved[0] = (ULONG_PTR)page;
        u.Reserved[1] = 0x10000;
        u.Reserved[2] = 0x10000;
        CHECK(!pHeapUsage(h, 0, FALSE, TRUE, &u) && GetLastError() == ERROR_SUCCESS);
        MEMORY_BASIC_INFORMATION mbi;
        CHECK(query_mbi_unaligned(page, &mbi) == 0 && mbi.State == MEM_COMMIT);
        CHECK(VirtualFree(page, 0, MEM_RELEASE));

        /* Destroyed heap handle returns ERROR_INVALID_HANDLE. */
        CHECK(HeapDestroy(h));
        u.cb = (DWORD)sizeof(u);
        CHECK(!pHeapUsage(h, 0, TRUE, FALSE, &u) && GetLastError() == ERROR_INVALID_HANDLE);
    }

    puts("PASS zero_heap_usage");
    return 0;
}
