// Dynamic Win64 guest test for verified retail Windows x64 rstrtmgr.dll export:
//   RmReserveHeap (ord #9, RVA 0x187f0)
// Cross-checks size boundary rejection (0, >5 MiB, UINT32_MAX, and upper-32-bit
// register truncation), LastError preservation, invalid RM call non-lockout,
// genuine private Win32 heap creation observable via GetProcessHeaps /
// HeapValidate / HeapLock / HeapSummary (unaligned) / HeapAlloc / HeapFree,
// one-shot lockout (ERROR_ACCESS_DENIED), post-reservation check ordering
// (ERROR_BAD_ARGUMENTS before ERROR_ACCESS_DENIED), and full Restart Manager
// session interoperability after reservation.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#ifndef ERROR_BAD_ARGUMENTS
#define ERROR_BAD_ARGUMENTS 160u
#endif
#ifndef ERROR_MORE_DATA
#define ERROR_MORE_DATA 234u
#endif

#define RM_MAX_HEAP_BYTES     0x00500000u
#define TEST_CCH_RM_KEY       32u
#define TEST_CCH_APP_NAME     255u
#define TEST_CCH_SVC_NAME     63u
#define TEST_RM_NO_SHUTDOWN   2u
#define TEST_RM_REBOOT_SELF   0x0010u

typedef struct {
    DWORD    dwProcessId;
    FILETIME ProcessStartTime;
} TEST_RM_UNIQUE_PROCESS;
_Static_assert(sizeof(TEST_RM_UNIQUE_PROCESS) == 12, "RM_UNIQUE_PROCESS size");

typedef struct {
    TEST_RM_UNIQUE_PROCESS Process;
    WCHAR                  strAppName[TEST_CCH_APP_NAME + 1];
    WCHAR                  strServiceShortName[TEST_CCH_SVC_NAME + 1];
    DWORD                  ApplicationType;
    ULONG                  AppStatus;
    DWORD                  TSSessionId;
    BOOL                   bRestartable;
} TEST_RM_PROCESS_INFO;
_Static_assert(sizeof(TEST_RM_PROCESS_INFO) == 668, "RM_PROCESS_INFO size");

typedef struct {
    DWORD  cb;
    DWORD  pad;
    SIZE_T cbAllocated;
    SIZE_T cbCommitted;
    SIZE_T cbReserved;
    SIZE_T cbMaxReserve;
} TEST_HEAP_SUMMARY;
_Static_assert(sizeof(TEST_HEAP_SUMMARY) == 40, "HEAP_SUMMARY size");

typedef DWORD (WINAPI *fn_RmReserveHeap)(DWORD);
typedef DWORD (WINAPI *fn_RmReserveHeap64)(UINT64);
typedef DWORD (WINAPI *fn_RmStartSession)(DWORD *, DWORD, LPWSTR);
typedef DWORD (WINAPI *fn_RmJoinSession)(DWORD *, LPCWSTR);
typedef DWORD (WINAPI *fn_RmEndSession)(DWORD);
typedef DWORD (WINAPI *fn_RmRegisterResources)(
    DWORD, UINT, LPCWSTR *, UINT, const TEST_RM_UNIQUE_PROCESS *, UINT, LPCWSTR *);
typedef DWORD (WINAPI *fn_RmGetList)(
    DWORD, UINT *, UINT *, TEST_RM_PROCESS_INFO *, LPDWORD);
typedef DWORD (WINAPI *fn_RmAddFilter)(
    DWORD, LPCWSTR, const TEST_RM_UNIQUE_PROCESS *, LPCWSTR, DWORD);
typedef DWORD (WINAPI *fn_RmGetFilterList)(DWORD, BYTE *, DWORD, DWORD *);
typedef BOOL  (WINAPI *fn_HeapSummary)(HANDLE, DWORD, void *);

static int handle_in_list(HANDLE target, const HANDLE *list, DWORD count) {
    for (DWORD i = 0; i < count; ++i) {
        if (list[i] == target) {
            return 1;
        }
    }
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE rm = LoadLibraryW(L"rstrtmgr.dll");
    CHECK(k32 != NULL && rm != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(rm));

    GET(rm, fn_RmReserveHeap, RmReserveHeap);
    GET(rm, fn_RmStartSession, RmStartSession);
    GET(rm, fn_RmJoinSession, RmJoinSession);
    GET(rm, fn_RmEndSession, RmEndSession);
    GET(rm, fn_RmRegisterResources, RmRegisterResources);
    GET(rm, fn_RmGetList, RmGetList);
    GET(rm, fn_RmAddFilter, RmAddFilter);
    GET(rm, fn_RmGetFilterList, RmGetFilterList);
    GET(k32, fn_HeapSummary, HeapSummary);

    fn_RmReserveHeap64 pRmReserveHeap64 = (fn_RmReserveHeap64)(void *)pRmReserveHeap;
    CHECK((void *)pRmReserveHeap != (void *)pRmStartSession);
    CHECK((void *)pRmReserveHeap != (void *)pRmEndSession);

    /* 1. Snapshot live Win32 heaps before calling RmReserveHeap. */
    DWORD before_n = GetProcessHeaps(0, NULL);
    CHECK(before_n >= 1u && before_n < 128u);
    HANDLE before_heaps[128];
    CHECK(GetProcessHeaps(before_n, before_heaps) == before_n);

    /* 2. Out-of-range sizes (and upper-32-bit garbage) return ERROR_BAD_ARGUMENTS,
     *    preserve LastError, create no heap, and do not consume the one-shot gate. */
    SetLastError(ERROR_INVALID_DATA);
    CHECK(pRmReserveHeap(0u) == ERROR_BAD_ARGUMENTS);
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(pRmReserveHeap(RM_MAX_HEAP_BYTES + 1u) == ERROR_BAD_ARGUMENTS);
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(pRmReserveHeap(0xFFFFFFFFu) == ERROR_BAD_ARGUMENTS);
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(pRmReserveHeap64(0x1234567800000000ULL) == ERROR_BAD_ARGUMENTS);
    CHECK(pRmReserveHeap64(0x1234567800500001ULL) == ERROR_BAD_ARGUMENTS);
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(GetProcessHeaps(0, NULL) == before_n);

    /* 3. Failing RM calls do not allocate a session or lock out RmReserveHeap. */
    CHECK(pRmStartSession(NULL, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pRmEndSession(0x12345678u) == ERROR_INVALID_HANDLE);
    CHECK(GetProcessHeaps(0, NULL) == before_n);

    /* 4. Positive reservation at the inclusive 5 MiB boundary with upper-32-bit tag
     *    (verifying retail `movl %ecx, %edi` 32-bit parameter ABI). */
    SetLastError(ERROR_INVALID_DATA);
    CHECK(pRmReserveHeap64(0xBEEF000000500000ULL) == ERROR_SUCCESS);
    CHECK(GetLastError() == ERROR_INVALID_DATA);

    /* Verify a real private Win32 heap was created and is live in GetProcessHeaps. */
    DWORD after_n = GetProcessHeaps(0, NULL);
    CHECK(after_n == before_n + 1u && after_n <= 128u);
    HANDLE after_heaps[128];
    CHECK(GetProcessHeaps(after_n, after_heaps) == after_n);

    HANDLE reserved_heap = NULL;
    DWORD new_count = 0;
    for (DWORD i = 0; i < after_n; ++i) {
        if (!handle_in_list(after_heaps[i], before_heaps, before_n)) {
            reserved_heap = after_heaps[i];
            new_count++;
        }
    }
    CHECK(new_count == 1u && reserved_heap != NULL);
    CHECK(reserved_heap != GetProcessHeap());
    CHECK(HeapValidate(reserved_heap, 0, NULL) != 0);
    CHECK(HeapLock(reserved_heap) != 0);
    CHECK(HeapUnlock(reserved_heap) != 0);

    /* Exercise allocation, unaligned HeapSummary, and free on the reserved private heap. */
    void *blk = HeapAlloc(reserved_heap, HEAP_ZERO_MEMORY, 256u);
    CHECK(blk != NULL);
    CHECK(HeapSize(reserved_heap, 0, blk) == 256u);
    BYTE *b = (BYTE *)blk;
    for (size_t i = 0; i < 256u; ++i) {
        CHECK(b[i] == 0);
    }

    BYTE raw_sum[sizeof(TEST_HEAP_SUMMARY) + 2];
    memset(raw_sum, 0x5A, sizeof(raw_sum));
    DWORD sum_cb = (DWORD)sizeof(TEST_HEAP_SUMMARY);
    memcpy(raw_sum + 1, &sum_cb, sizeof(sum_cb));
    CHECK(pHeapSummary(reserved_heap, 0, raw_sum + 1) != 0);
    CHECK(raw_sum[0] == 0x5A && raw_sum[sizeof(raw_sum) - 1] == 0x5A);
    TEST_HEAP_SUMMARY hs;
    memcpy(&hs, raw_sum + 1, sizeof(hs));
    CHECK(hs.cb == sizeof(TEST_HEAP_SUMMARY));
    CHECK(hs.cbAllocated == 256u && hs.cbCommitted >= 256u);
    CHECK(HeapFree(reserved_heap, 0, blk) != 0);

    /* 5. Post-reservation lockout and retail check ordering:
     *    valid sizes -> ERROR_ACCESS_DENIED (5), no additional heap created;
     *    invalid sizes -> still ERROR_BAD_ARGUMENTS (160). */
    SetLastError(ERROR_INVALID_DATA);
    CHECK(pRmReserveHeap(1u) == ERROR_ACCESS_DENIED);
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(pRmReserveHeap(RM_MAX_HEAP_BYTES) == ERROR_ACCESS_DENIED);
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    CHECK(GetProcessHeaps(0, NULL) == after_n);

    CHECK(pRmReserveHeap(0u) == ERROR_BAD_ARGUMENTS);
    CHECK(pRmReserveHeap(RM_MAX_HEAP_BYTES + 1u) == ERROR_BAD_ARGUMENTS);
    CHECK(GetLastError() == ERROR_INVALID_DATA);

    /* 6. Restart Manager session lifecycle interoperates cleanly after reservation. */
    DWORD h_primary = 0;
    DWORD h_joined = 0;
    WCHAR key[TEST_CCH_RM_KEY + 1];
    memset(key, 0, sizeof(key));
    CHECK(pRmStartSession(&h_primary, 0, key) == ERROR_SUCCESS);
    CHECK(h_primary != 0u && wcslen(key) == TEST_CCH_RM_KEY);
    CHECK(pRmJoinSession(&h_joined, key) == ERROR_SUCCESS);
    CHECK(h_joined != 0u && h_joined != h_primary);

    TEST_RM_UNIQUE_PROCESS self_proc;
    self_proc.dwProcessId = GetCurrentProcessId();
    self_proc.ProcessStartTime.dwLowDateTime = 0x11223344u;
    self_proc.ProcessStartTime.dwHighDateTime = 0x01DB0001u;
    CHECK(pRmRegisterResources(h_primary, 0, NULL, 1, &self_proc, 0, NULL) == ERROR_SUCCESS);
    CHECK(pRmAddFilter(h_primary, NULL, &self_proc, NULL, TEST_RM_NO_SHUTDOWN) == ERROR_SUCCESS);

    UINT needed = 0;
    UINT count = 0;
    DWORD reasons = 0;
    CHECK(pRmGetList(h_joined, &needed, &count, NULL, &reasons) == ERROR_MORE_DATA);
    CHECK(needed == 1u && count == 0u && (reasons & TEST_RM_REBOOT_SELF) != 0u);

    TEST_RM_PROCESS_INFO info;
    memset(&info, 0, sizeof(info));
    count = 1u;
    CHECK(pRmGetList(h_joined, &needed, &count, &info, &reasons) == ERROR_SUCCESS);
    CHECK(count == 1u && info.Process.dwProcessId == self_proc.dwProcessId);

    DWORD flt_needed = 0;
    CHECK(pRmGetFilterList(h_primary, NULL, 0, &flt_needed) == ERROR_MORE_DATA);
    CHECK(flt_needed >= 32u);

    CHECK(pRmEndSession(h_joined) == ERROR_SUCCESS);
    CHECK(pRmEndSession(h_primary) == ERROR_SUCCESS);

    /* Reservation remains locked out after sessions end. */
    CHECK(pRmReserveHeap(0x1000u) == ERROR_ACCESS_DENIED);
    CHECK(pRmReserveHeap(0u) == ERROR_BAD_ARGUMENTS);

    puts("PASS zero_rstrtmgr_retail");
    return 0;
}
