// Dynamic Win64 guest test for verified guest-local ktmw32.dll retail exports:
//   PrivCreateTransaction                (ord #26, RVA 0x2260)
//   PrivIsLogWritableTransactionManager  (ord #27, RVA 0x23d0)
// Cross-checks custom UOW creation, unaligned SECURITY_ATTRIBUTES / UOW /
// Description inputs, live UOW collision rejection (ERROR_ALREADY_EXISTS),
// full 2PC enlistment commit & rollback interoperability, PAGE_NOACCESS and
// page-straddling pointer validation (ERROR_NOACCESS), durable vs volatile TM
// log-writability probing (TRUE / ERROR_TM_VOLATILE), LastError preservation
// on success, closed/non-TM handle rejection, and withheld CRM propagation
// stub presence.
#undef _WIN32_WINNT
#include "check.h"
#include <ktmw32.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#ifndef ERROR_TM_VOLATILE
#define ERROR_TM_VOLATILE 6828u
#endif
#ifndef ERROR_TRANSACTION_NOT_FOUND
#define ERROR_TRANSACTION_NOT_FOUND 6715u
#endif
#ifndef TRANSACTION_DO_NOT_PROMOTE
#define TRANSACTION_DO_NOT_PROMOTE 0x00000001u
#endif
#ifndef TRANSACTION_ALL_ACCESS
#define TRANSACTION_ALL_ACCESS 0x0012003Fu
#endif
#ifndef HANDLE_FLAG_INHERIT
#define HANDLE_FLAG_INHERIT 0x00000001u
#endif

#define TX_OUTCOME_UNDETERMINED 1u
#define TX_OUTCOME_COMMITTED    2u
#define TX_OUTCOME_ABORTED      3u

typedef HANDLE (WINAPI *fn_PrivCreateTransaction)(
    LPSECURITY_ATTRIBUTES lpTransactionAttributes,
    LPGUID UOW,
    DWORD CreateOptions,
    DWORD IsolationLevel,
    DWORD IsolationFlags,
    DWORD Timeout,
    LPWSTR Description
);

typedef BOOL (WINAPI *fn_PrivIsLogWritableTransactionManager)(
    HANDLE TransactionManagerHandle
);

typedef HANDLE (WINAPI *fn_OpenTransaction)(DWORD, LPGUID);
typedef BOOL   (WINAPI *fn_GetTransactionId)(HANDLE, LPGUID);
typedef BOOL   (WINAPI *fn_GetTransactionInformation)(HANDLE, PDWORD, PDWORD, PDWORD, PDWORD, DWORD, LPWSTR);
typedef BOOL   (WINAPI *fn_CommitTransactionAsync)(HANDLE);
typedef BOOL   (WINAPI *fn_RollbackTransaction)(HANDLE);
typedef HANDLE (WINAPI *fn_CreateTransactionManager)(LPSECURITY_ATTRIBUTES, LPWSTR, ULONG, ULONG);
typedef HANDLE (WINAPI *fn_OpenTransactionManager)(LPWSTR, ACCESS_MASK, ULONG);
typedef HANDLE (WINAPI *fn_OpenTransactionManagerById)(LPGUID, ACCESS_MASK, ULONG);
typedef BOOL   (WINAPI *fn_GetTransactionManagerId)(HANDLE, LPGUID);
typedef BOOL   (WINAPI *fn_RecoverTransactionManager)(HANDLE);
typedef BOOL   (WINAPI *fn_RollforwardTransactionManager)(HANDLE, PLARGE_INTEGER);
typedef BOOL   (WINAPI *fn_RenameTransactionManager)(LPWSTR, LPGUID);
typedef HANDLE (WINAPI *fn_CreateResourceManager)(LPSECURITY_ATTRIBUTES, LPGUID, DWORD, HANDLE, LPWSTR);
typedef HANDLE (WINAPI *fn_CreateEnlistment)(LPSECURITY_ATTRIBUTES, HANDLE, HANDLE, ULONG, DWORD, PVOID);
typedef BOOL   (WINAPI *fn_GetNotificationResourceManager)(HANDLE, PTRANSACTION_NOTIFICATION, ULONG, DWORD, PULONG);
typedef BOOL   (WINAPI *fn_PrepareComplete)(HANDLE, PLARGE_INTEGER);
typedef BOOL   (WINAPI *fn_CommitComplete)(HANDLE, PLARGE_INTEGER);

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ktm = LoadLibraryW(L"ktmw32.dll");
    CHECK(k32 != NULL && ktm != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ktm));

    GET(ktm, fn_PrivCreateTransaction, PrivCreateTransaction);
    GET(ktm, fn_PrivIsLogWritableTransactionManager, PrivIsLogWritableTransactionManager);
    GET(ktm, fn_OpenTransaction, OpenTransaction);
    GET(ktm, fn_GetTransactionId, GetTransactionId);
    GET(ktm, fn_GetTransactionInformation, GetTransactionInformation);
    GET(ktm, fn_CommitTransactionAsync, CommitTransactionAsync);
    GET(ktm, fn_RollbackTransaction, RollbackTransaction);
    GET(ktm, fn_CreateTransactionManager, CreateTransactionManager);
    GET(ktm, fn_OpenTransactionManager, OpenTransactionManager);
    GET(ktm, fn_OpenTransactionManagerById, OpenTransactionManagerById);
    GET(ktm, fn_GetTransactionManagerId, GetTransactionManagerId);
    GET(ktm, fn_RecoverTransactionManager, RecoverTransactionManager);
    GET(ktm, fn_RollforwardTransactionManager, RollforwardTransactionManager);
    GET(ktm, fn_RenameTransactionManager, RenameTransactionManager);
    GET(ktm, fn_CreateResourceManager, CreateResourceManager);
    GET(ktm, fn_CreateEnlistment, CreateEnlistment);
    GET(ktm, fn_GetNotificationResourceManager, GetNotificationResourceManager);
    GET(ktm, fn_PrepareComplete, PrepareComplete);
    GET(ktm, fn_CommitComplete, CommitComplete);

    /* Withheld CRM propagation exports remain distinct stub thunks (not invoked). */
    const char *withheld_names[] = {
        "PrivPropagationComplete",
        "PrivPropagationFailed",
        "PrivRegisterProtocolAddressInformation",
    };
    for (size_t i = 0; i < sizeof(withheld_names) / sizeof(withheld_names[0]); i++) {
        FARPROC fp = GetProcAddress(ktm, withheld_names[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pPrivCreateTransaction);
        CHECK((void *)fp != (void *)pPrivIsLogWritableTransactionManager);
    }

    /* ---------------------------------------------------------------------
     * 1. PrivCreateTransaction: unaligned inputs, custom UOW, inherit flag,
     *    collision rejection, 2PC commit, close + UOW reuse + rollback.
     * --------------------------------------------------------------------- */
    const GUID custom_uow = {
        0x44536271u, 0x2635u, 0x0817u,
        {0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xF0, 0x12}
    };
    BYTE uow_raw[sizeof(GUID) + 4];
    memset(uow_raw, 0xCC, sizeof(uow_raw));
    memcpy(uow_raw + 1, &custom_uow, sizeof(GUID));

    SECURITY_ATTRIBUTES sa;
    sa.nLength = sizeof(SECURITY_ATTRIBUTES);
    sa.lpSecurityDescriptor = NULL;
    sa.bInheritHandle = TRUE;
    BYTE sa_raw[sizeof(SECURITY_ATTRIBUTES) + 4];
    memset(sa_raw, 0xAA, sizeof(sa_raw));
    memcpy(sa_raw + 1, &sa, sizeof(SECURITY_ATTRIBUTES));

    const WCHAR desc_src[] = L"GuestPrivTx";
    BYTE desc_raw[sizeof(desc_src) + 4];
    memset(desc_raw, 0x55, sizeof(desc_raw));
    memcpy(desc_raw + 1, desc_src, sizeof(desc_src));

    SetLastError(ERROR_INVALID_PARAMETER);
    HANDLE tx1 = pPrivCreateTransaction(
        (LPSECURITY_ATTRIBUTES)(void *)(sa_raw + 1),
        (LPGUID)(void *)(uow_raw + 1),
        TRANSACTION_DO_NOT_PROMOTE,
        0x123u,
        0x45u,
        4500u,
        (LPWSTR)(void *)(desc_raw + 1)
    );
    CHECK(tx1 != INVALID_HANDLE_VALUE && tx1 != NULL);
    CHECK(GetLastError() == ERROR_SUCCESS);

    DWORD hflags = 0;
    CHECK(GetHandleInformation(tx1, &hflags));
    CHECK((hflags & HANDLE_FLAG_INHERIT) != 0);

    /* Unaligned GetTransactionId must match custom UOW exactly. */
    BYTE got_uow_raw[sizeof(GUID) + 4];
    memset(got_uow_raw, 0xDD, sizeof(got_uow_raw));
    CHECK(pGetTransactionId(tx1, (LPGUID)(void *)(got_uow_raw + 1)));
    CHECK(got_uow_raw[0] == 0xDD && got_uow_raw[1 + sizeof(GUID)] == 0xDD);
    CHECK(memcmp(got_uow_raw + 1, &custom_uow, sizeof(GUID)) == 0);

    /* OpenTransaction discovers the PrivCreateTransaction UOW. */
    HANDLE tx2 = pOpenTransaction(TRANSACTION_ALL_ACCESS, (LPGUID)(void *)(uow_raw + 1));
    CHECK(tx2 != INVALID_HANDLE_VALUE && tx2 != tx1);

    DWORD outcome = 0, iso_level = 0, iso_flags = 0, timeout = 0;
    WCHAR desc_out[80];
    memset(desc_out, 0, sizeof(desc_out));
    CHECK(pGetTransactionInformation(
        tx2, &outcome, &iso_level, &iso_flags, &timeout, sizeof(desc_out), desc_out
    ));
    CHECK(outcome == TX_OUTCOME_UNDETERMINED);
    CHECK(iso_level == 0x123u);
    CHECK(iso_flags == 0x45u);
    CHECK(timeout == 4500u);
    CHECK(wcscmp(desc_out, L"GuestPrivTx") == 0);

    /* Live duplicate UOW must fail with ERROR_ALREADY_EXISTS. */
    SetLastError(ERROR_SUCCESS);
    CHECK(pPrivCreateTransaction(NULL, (LPGUID)(void *)(uow_raw + 1), 0, 0, 0, 0, NULL)
          == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_ALREADY_EXISTS);

    /* Full 2PC enlistment commit on the PrivCreateTransaction handle. */
    HANDLE vtm = pCreateTransactionManager(NULL, NULL, TRANSACTION_MANAGER_VOLATILE, 0);
    CHECK(vtm != INVALID_HANDLE_VALUE);
    GUID rm_id = {0x91000001u, 0x1122u, 0x3344u, {1, 2, 3, 4, 5, 6, 7, 8}};
    HANDLE rm = pCreateResourceManager(NULL, &rm_id, RESOURCE_MANAGER_VOLATILE, vtm, NULL);
    CHECK(rm != INVALID_HANDLE_VALUE);
    HANDLE en = pCreateEnlistment(
        NULL, rm, tx1,
        TRANSACTION_NOTIFY_PREPARE | TRANSACTION_NOTIFY_COMMIT | TRANSACTION_NOTIFY_ROLLBACK,
        0, (PVOID)(uintptr_t)0xCAFEu
    );
    CHECK(en != INVALID_HANDLE_VALUE);

    CHECK(pCommitTransactionAsync(tx1));
    TRANSACTION_NOTIFICATION notif;
    ULONG ret_len = 0;
    memset(&notif, 0, sizeof(notif));
    CHECK(pGetNotificationResourceManager(rm, &notif, sizeof(notif), 0, &ret_len));
    CHECK(notif.TransactionNotification == TRANSACTION_NOTIFY_PREPARE);
    CHECK((uintptr_t)notif.TransactionKey == (uintptr_t)0xCAFEu);
    CHECK(pPrepareComplete(en, NULL));

    memset(&notif, 0, sizeof(notif));
    CHECK(pGetNotificationResourceManager(rm, &notif, sizeof(notif), 0, &ret_len));
    CHECK(notif.TransactionNotification == TRANSACTION_NOTIFY_COMMIT);
    CHECK(pCommitComplete(en, NULL));

    CHECK(WaitForSingleObject(tx2, 0) == WAIT_OBJECT_0);
    CHECK(pGetTransactionInformation(tx2, &outcome, NULL, NULL, NULL, 0, NULL));
    CHECK(outcome == TX_OUTCOME_COMMITTED);

    /* Non-TM handles (tx, rm, en, event) must fail PrivIsLogWritableTransactionManager. */
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    const HANDLE non_tm_handles[] = { tx1, rm, en, ev };
    for (size_t i = 0; i < sizeof(non_tm_handles) / sizeof(non_tm_handles[0]); i++) {
        SetLastError(ERROR_SUCCESS);
        CHECK(!pPrivIsLogWritableTransactionManager(non_tm_handles[i]));
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    }
    CHECK(CloseHandle(ev));

    /* Volatile TM has no log stream -> ERROR_TM_VOLATILE. */
    SetLastError(ERROR_SUCCESS);
    CHECK(!pPrivIsLogWritableTransactionManager(vtm));
    CHECK(GetLastError() == ERROR_TM_VOLATILE);

    CHECK(CloseHandle(en));
    CHECK(CloseHandle(rm));
    CHECK(CloseHandle(vtm));
    CHECK(CloseHandle(tx2));
    CHECK(CloseHandle(tx1));

    /* Closed UOW disappears and can be created anew & rolled back. */
    SetLastError(ERROR_SUCCESS);
    CHECK(pOpenTransaction(TRANSACTION_ALL_ACCESS, (LPGUID)(void *)(uow_raw + 1))
          == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_TRANSACTION_NOT_FOUND);

    HANDLE tx_reused = pPrivCreateTransaction(
        NULL, (LPGUID)(void *)(uow_raw + 1), 0, 0, 0, 0, NULL
    );
    CHECK(tx_reused != INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(pGetTransactionInformation(tx_reused, NULL, NULL, NULL, &timeout, 0, NULL));
    CHECK(timeout == INFINITE);
    CHECK(pRollbackTransaction(tx_reused));
    CHECK(pGetTransactionInformation(tx_reused, &outcome, NULL, NULL, NULL, 0, NULL));
    CHECK(outcome == TX_OUTCOME_ABORTED);
    CHECK(CloseHandle(tx_reused));

    /* NULL and all-zero UOW generate distinct non-zero UOWs; >64-char description truncates. */
    WCHAR long_desc[82];
    for (int i = 0; i < 80; i++) long_desc[i] = L'Z';
    long_desc[80] = 0;
    HANDLE tx_null = pPrivCreateTransaction(NULL, NULL, 0, 0, 0, INFINITE, long_desc);
    GUID zero_guid;
    memset(&zero_guid, 0, sizeof(zero_guid));
    HANDLE tx_zero = pPrivCreateTransaction(NULL, &zero_guid, 0, 0, 0, 0, NULL);
    CHECK(tx_null != INVALID_HANDLE_VALUE && tx_zero != INVALID_HANDLE_VALUE);
    GUID uow_a, uow_b;
    CHECK(pGetTransactionId(tx_null, &uow_a));
    CHECK(pGetTransactionId(tx_zero, &uow_b));
    CHECK(memcmp(&uow_a, &zero_guid, sizeof(GUID)) != 0);
    CHECK(memcmp(&uow_b, &zero_guid, sizeof(GUID)) != 0);
    CHECK(memcmp(&uow_a, &uow_b, sizeof(GUID)) != 0);
    memset(desc_out, 0, sizeof(desc_out));
    CHECK(pGetTransactionInformation(tx_null, NULL, NULL, NULL, &timeout, sizeof(desc_out), desc_out));
    CHECK(timeout == INFINITE);
    CHECK(wcslen(desc_out) == 64u);
    CHECK(CloseHandle(tx_null));
    CHECK(CloseHandle(tx_zero));

    /* Negative: invalid CreateOptions & PAGE_NOACCESS / page-straddling guest pointers. */
    SetLastError(ERROR_SUCCESS);
    CHECK(pPrivCreateTransaction(NULL, NULL, 0x2u, 0, 0, 0, NULL) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    BYTE *guard_region = (BYTE *)VirtualAlloc(NULL, 8192, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_region != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_region + 4096, 4096, PAGE_NOACCESS, &old_prot));
    /* Fill writable tail before guard page with non-NUL UTF-16 so description straddles into PAGE_NOACCESS. */
    memset(guard_region + 4080, 0x41, 16);

    SetLastError(ERROR_SUCCESS);
    CHECK(pPrivCreateTransaction((LPSECURITY_ATTRIBUTES)(void *)(guard_region + 4096), NULL, 0, 0, 0, 0, NULL)
          == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(ERROR_SUCCESS);
    CHECK(pPrivCreateTransaction(NULL, (LPGUID)(void *)(guard_region + 4092), 0, 0, 0, 0, NULL)
          == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(ERROR_SUCCESS);
    CHECK(pPrivCreateTransaction(NULL, NULL, 0, 0, 0, 0, (LPWSTR)(void *)(guard_region + 4088))
          == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    CHECK(VirtualFree(guard_region, 0, MEM_RELEASE));

    /* ---------------------------------------------------------------------
     * 2. PrivIsLogWritableTransactionManager: invalid handles, durable TM,
     *    LastError preservation, open-by-log/id, rollforward, close + rename.
     * --------------------------------------------------------------------- */
    const HANDLE bad_handles[] = { NULL, INVALID_HANDLE_VALUE, (HANDLE)(uintptr_t)0xdeadbeefULL };
    for (size_t i = 0; i < sizeof(bad_handles) / sizeof(bad_handles[0]); i++) {
        SetLastError(ERROR_SUCCESS);
        CHECK(!pPrivIsLogWritableTransactionManager(bad_handles[i]));
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    }

    WCHAR log_a[] = L"C:\\ktm\\guest_priv_writable_a.blf";
    WCHAR log_b[] = L"C:\\ktm\\guest_priv_writable_b.blf";
    HANDLE tm = pCreateTransactionManager(NULL, log_a, 0, 0);
    CHECK(tm != INVALID_HANDLE_VALUE);

    GUID tm_id;
    CHECK(pGetTransactionManagerId(tm, &tm_id));

    /* Success must return TRUE without clobbering LastError (retail 0x18000240e). */
    SetLastError(ERROR_INVALID_PARAMETER);
    CHECK(pPrivIsLogWritableTransactionManager(tm) == TRUE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    HANDLE tm_log = pOpenTransactionManager(log_a, 0, 0);
    HANDLE tm_by_id = pOpenTransactionManagerById(&tm_id, 0, 0);
    CHECK(tm_log != INVALID_HANDLE_VALUE && tm_by_id != INVALID_HANDLE_VALUE);
    CHECK(pPrivIsLogWritableTransactionManager(tm_log) == TRUE);
    CHECK(pPrivIsLogWritableTransactionManager(tm_by_id) == TRUE);

    CHECK(pRecoverTransactionManager(tm));
    LARGE_INTEGER target_clk;
    target_clk.QuadPart = 88;
    CHECK(pRollforwardTransactionManager(tm, &target_clk));
    CHECK(pPrivIsLogWritableTransactionManager(tm) == TRUE);

    CHECK(CloseHandle(tm_by_id));
    CHECK(CloseHandle(tm_log));
    CHECK(CloseHandle(tm));

    /* Closed TM handle must be rejected. */
    SetLastError(ERROR_SUCCESS);
    CHECK(!pPrivIsLogWritableTransactionManager(tm));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    /* Rename closed durable TM and reopen -> still writable. */
    CHECK(pRenameTransactionManager(log_b, &tm_id));
    HANDLE tm_reopened = pOpenTransactionManager(log_b, 0, 0);
    CHECK(tm_reopened != INVALID_HANDLE_VALUE);
    CHECK(pPrivIsLogWritableTransactionManager(tm_reopened) == TRUE);
    CHECK(CloseHandle(tm_reopened));

    CHECK(FreeLibrary(ktm));
    puts("PASS zero_ktmw32_retail");
    return 0;
}
