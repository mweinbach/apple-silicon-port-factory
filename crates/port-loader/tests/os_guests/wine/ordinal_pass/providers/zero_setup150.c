// Dynamic Win64 guest test for retail-verified setupapi.dll export:
//   AcquireSCMLock (canonical Wine / Windows 2000 alias of pSetupAcquireSCMLock).
// Strictly guest-local: exercises advapi32 guest SCM lock handles, access
// rights, handle-type checks, unaligned +1 buffers, and 0x4000-stride guard
// pages, cleaning up all handles and mappings before exiting.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <winsvc.h>

#define BIND(mod, name, type)                                \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#ifndef SC_MANAGER_CONNECT
#define SC_MANAGER_CONNECT 0x0001u
#endif
#ifndef SC_MANAGER_LOCK
#define SC_MANAGER_LOCK 0x0008u
#endif
#ifndef SC_MANAGER_ALL_ACCESS
#define SC_MANAGER_ALL_ACCESS 0x000F003Fu
#endif
#ifndef ERROR_INVALID_SERVICE_LOCK
#define ERROR_INVALID_SERVICE_LOCK 1071u
#endif

typedef DWORD     (WINAPI *AcquireSCMLockFn)(SC_HANDLE, SC_LOCK *);
typedef SC_HANDLE (WINAPI *OpenSCManagerWFn)(LPCWSTR, LPCWSTR, DWORD);
typedef BOOL      (WINAPI *UnlockServiceDatabaseFn)(SC_LOCK);
typedef BOOL      (WINAPI *QueryServiceLockStatusWFn)(SC_HANDLE, LPQUERY_SERVICE_LOCK_STATUSW, DWORD, LPDWORD);
typedef BOOL      (WINAPI *CloseServiceHandleFn)(SC_HANDLE);

_Static_assert(sizeof(SC_HANDLE) == 8, "Win64 SC_HANDLE size");
_Static_assert(sizeof(SC_LOCK) == 8, "Win64 SC_LOCK size");

int main(void) {
    // Probe candidate export first.
    HMODULE setupapi = LoadLibraryA("setupapi.dll");
    CHECK(setupapi != NULL);
    BIND(setupapi, AcquireSCMLock, AcquireSCMLockFn);

    CHECK(pAcquireSCMLock(NULL, NULL) == ERROR_INVALID_PARAMETER);
    {
        SC_LOCK probe_lock = (SC_LOCK)(uintptr_t)0xDEADBEEF11223344ULL;
        CHECK(pAcquireSCMLock(NULL, &probe_lock) == ERROR_INVALID_HANDLE);
        CHECK(probe_lock == NULL);
    }

    HMODULE advapi32 = LoadLibraryA("advapi32.dll");
    CHECK(advapi32 != NULL);
    BIND(advapi32, OpenSCManagerW, OpenSCManagerWFn);
    BIND(advapi32, UnlockServiceDatabase, UnlockServiceDatabaseFn);
    BIND(advapi32, QueryServiceLockStatusW, QueryServiceLockStatusWFn);
    BIND(advapi32, CloseServiceHandle, CloseServiceHandleFn);

    // 1. Positive: SC_MANAGER_LOCK acquires a real guest SC_LOCK handle.
    SC_HANDLE scm_lock = pOpenSCManagerW(NULL, NULL, SC_MANAGER_LOCK);
    CHECK(scm_lock != NULL);

    SC_LOCK lock1 = (SC_LOCK)(uintptr_t)0xCAFEBABE12345678ULL;
    CHECK(pAcquireSCMLock(scm_lock, &lock1) == ERROR_SUCCESS);
    CHECK(lock1 != NULL && lock1 != (SC_LOCK)(uintptr_t)0xCAFEBABE12345678ULL);

    // Passing a live SC_LOCK as hSCManager fails with ERROR_INVALID_HANDLE and clears *pLock.
    {
        SC_LOCK wrong_type_out = (SC_LOCK)(uintptr_t)0x1111222233334444ULL;
        CHECK(pAcquireSCMLock((SC_HANDLE)lock1, &wrong_type_out) == ERROR_INVALID_HANDLE);
        CHECK(wrong_type_out == NULL);
    }

    // Unlock succeeds once, then fails with ERROR_INVALID_SERVICE_LOCK.
    CHECK(pUnlockServiceDatabase(lock1) == TRUE);
    SetLastError(0);
    CHECK(pUnlockServiceDatabase(lock1) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_SERVICE_LOCK);

    // Re-acquiring on the same SCM handle succeeds.
    SC_LOCK lock2 = NULL;
    CHECK(pAcquireSCMLock(scm_lock, &lock2) == ERROR_SUCCESS);
    CHECK(lock2 != NULL);
    CHECK(pUnlockServiceDatabase(lock2) == TRUE);

    // 2. Positive: SC_MANAGER_ALL_ACCESS + QueryServiceLockStatusW + concurrent compatibility lock.
    SC_HANDLE scm_all = pOpenSCManagerW(NULL, NULL, SC_MANAGER_ALL_ACCESS);
    CHECK(scm_all != NULL);
    SC_LOCK lock_a = NULL;
    SC_LOCK lock_b = NULL;
    CHECK(pAcquireSCMLock(scm_lock, &lock_a) == ERROR_SUCCESS);
    CHECK(lock_a != NULL);
    CHECK(pAcquireSCMLock(scm_all, &lock_b) == ERROR_SUCCESS);
    CHECK(lock_b != NULL && lock_b != lock_a);
    {
        BYTE status_buf[0x110];
        DWORD needed = 0;
        memset(status_buf, 0xCC, sizeof(status_buf));
        CHECK(pQueryServiceLockStatusW(
            scm_all,
            (LPQUERY_SERVICE_LOCK_STATUSW)status_buf,
            (DWORD)sizeof(status_buf),
            &needed) == TRUE);
        CHECK(needed >= 24u);
    }
    CHECK(pUnlockServiceDatabase(lock_a) == TRUE);
    CHECK(pUnlockServiceDatabase(lock_b) == TRUE);
    CHECK(pCloseServiceHandle(scm_all) == TRUE);

    // 3. Positive: GENERIC_EXECUTE grants SC_MANAGER_LOCK.
    {
        SC_HANDLE scm_exec = pOpenSCManagerW(NULL, NULL, GENERIC_EXECUTE);
        CHECK(scm_exec != NULL);
        SC_LOCK exec_lock = NULL;
        CHECK(pAcquireSCMLock(scm_exec, &exec_lock) == ERROR_SUCCESS);
        CHECK(exec_lock != NULL);
        CHECK(pUnlockServiceDatabase(exec_lock) == TRUE);
        CHECK(pCloseServiceHandle(scm_exec) == TRUE);
    }

    // 4. Negative: SC_MANAGER_CONNECT lacks SC_MANAGER_LOCK -> ERROR_ACCESS_DENIED + clears output.
    {
        SC_HANDLE scm_ro = pOpenSCManagerW(NULL, NULL, SC_MANAGER_CONNECT);
        CHECK(scm_ro != NULL);
        SC_LOCK denied_lock = (SC_LOCK)(uintptr_t)0x5555666677778888ULL;
        CHECK(pAcquireSCMLock(scm_ro, &denied_lock) == ERROR_ACCESS_DENIED);
        CHECK(denied_lock == NULL);
        CHECK(pCloseServiceHandle(scm_ro) == TRUE);

        // Closed SCM handle fails with ERROR_INVALID_HANDLE and clears output.
        SC_LOCK closed_lock = (SC_LOCK)(uintptr_t)0x9999AAAABBBBCCCCULL;
        CHECK(pAcquireSCMLock(scm_ro, &closed_lock) == ERROR_INVALID_HANDLE);
        CHECK(closed_lock == NULL);
    }

    // 5. Negative: bogus SCM handle fails with ERROR_INVALID_HANDLE and clears output.
    {
        SC_LOCK bogus_lock = (SC_LOCK)(uintptr_t)0xABCDEF0123456789ULL;
        CHECK(pAcquireSCMLock((SC_HANDLE)(uintptr_t)0xDEAD0001u, &bogus_lock) == ERROR_INVALID_HANDLE);
        CHECK(bogus_lock == NULL);
    }

    // 6. Odd-aligned (+1) output buffer with canary bytes on both sides.
    {
        BYTE odd[1 + sizeof(SC_LOCK) + 1];
        memset(odd, 0xA5, sizeof(odd));
        SC_LOCK *odd_ptr = (SC_LOCK *)(void *)(odd + 1);
        CHECK(pAcquireSCMLock(scm_lock, odd_ptr) == ERROR_SUCCESS);
        CHECK(odd[0] == 0xA5u);
        CHECK(odd[sizeof(odd) - 1] == 0xA5u);
        SC_LOCK acquired = NULL;
        memcpy(&acquired, odd + 1, sizeof(acquired));
        CHECK(acquired != NULL);
        CHECK(pUnlockServiceDatabase(acquired) == TRUE);

        // Failing call clears odd-aligned buffer without disturbing canaries.
        CHECK(pAcquireSCMLock(NULL, odd_ptr) == ERROR_INVALID_HANDLE);
        CHECK(odd[0] == 0xA5u);
        CHECK(odd[sizeof(odd) - 1] == 0xA5u);
        SC_LOCK cleared = (SC_LOCK)(uintptr_t)1;
        memcpy(&cleared, odd + 1, sizeof(cleared));
        CHECK(cleared == NULL);
    }

    // 7. 3-page 0x4000-stride guard-page tests: [RW | PAGE_NOACCESS | PAGE_READONLY].
    {
        BYTE *region = (BYTE *)VirtualAlloc(
            NULL,
            3u * PAGE_STRIDE,
            MEM_RESERVE | MEM_COMMIT,
            PAGE_READWRITE);
        CHECK(region != NULL);
        BYTE *noacc = region + PAGE_STRIDE;
        BYTE *ro = region + 2u * PAGE_STRIDE;
        DWORD old_prot = 0;
        CHECK(VirtualProtect(noacc, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
        CHECK(VirtualProtect(ro, PAGE_STRIDE, PAGE_READONLY, &old_prot));

        // Exact tail placement right before PAGE_NOACCESS succeeds.
        SC_LOCK *tail_ptr = (SC_LOCK *)(void *)(noacc - sizeof(SC_LOCK));
        CHECK(pAcquireSCMLock(scm_lock, tail_ptr) == ERROR_SUCCESS);
        SC_LOCK tail_lock = NULL;
        memcpy(&tail_lock, tail_ptr, sizeof(tail_lock));
        CHECK(tail_lock != NULL);
        CHECK(pUnlockServiceDatabase(tail_lock) == TRUE);

        // Unwritable / unmapped / straddling outputs fail safely without faulting.
        CHECK(pAcquireSCMLock(scm_lock, (SC_LOCK *)(void *)noacc) == ERROR_INVALID_PARAMETER);
        CHECK(pAcquireSCMLock(scm_lock, (SC_LOCK *)(void *)ro) == ERROR_INVALID_PARAMETER);
        CHECK(pAcquireSCMLock(scm_lock, (SC_LOCK *)(void *)(noacc - 4u)) == ERROR_INVALID_PARAMETER);

        CHECK(VirtualFree(region, 0, MEM_RELEASE));
    }

    CHECK(pCloseServiceHandle(scm_lock) == TRUE);

    puts("PASS zero_setup150");
    return 0;
}
