// Win64 guest coverage for local Kernel Transaction Manager (ktmw32.dll)
// Transaction Managers, Resource Managers, Enlistments, 2PC, single-phase
// reject, superior enlistments, recovery blobs, and async IOCP notifications.
#undef _WIN32_WINNT
#include "check.h"
#include <ktmw32.h>

#define KTM_API(fn) __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(ktm, #fn); CHECK(p##fn)

static int check_tm_lifecycle(HMODULE ktm) {
    KTM_API(CreateTransactionManager);
    KTM_API(OpenTransactionManager);
    KTM_API(OpenTransactionManagerById);
    KTM_API(GetTransactionManagerId);
    KTM_API(GetCurrentClockTransactionManager);
    KTM_API(RecoverTransactionManager);
    KTM_API(RollforwardTransactionManager);
    KTM_API(RenameTransactionManager);
    KTM_API(CreateResourceManager);

    CHECK(pCreateTransactionManager(NULL, L"C:\\ktm\\bad.blf", TRANSACTION_MANAGER_VOLATILE, 0) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pCreateTransactionManager(NULL, NULL, 0, 0) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    HANDLE vtm = pCreateTransactionManager(NULL, NULL, TRANSACTION_MANAGER_VOLATILE, 0);
    CHECK(vtm != INVALID_HANDLE_VALUE);
    CHECK(pRecoverTransactionManager(vtm));

    BYTE clk_raw[16];
    memset(clk_raw, 0x55, sizeof(clk_raw));
    CHECK(pGetCurrentClockTransactionManager(vtm, (PLARGE_INTEGER)(clk_raw + 1)));
    LARGE_INTEGER clk;
    memcpy(&clk, clk_raw + 1, sizeof(clk));
    CHECK(clk.QuadPart >= 1 && clk_raw[0] == 0x55 && clk_raw[9] == 0x55);

    CHECK(!pRollforwardTransactionManager(vtm, NULL));
    CHECK(GetLastError() == ERROR_TM_VOLATILE);

    GUID rm_guid = {0x11111111u, 0x2222u, 0x3333u, {1, 2, 3, 4, 5, 6, 7, 8}};
    CHECK(pCreateResourceManager(NULL, &rm_guid, 0, vtm, NULL) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_TM_VOLATILE);
    CHECK(CloseHandle(vtm));

    WCHAR log_a[] = L"C:\\ktm\\guest_tm_a.blf";
    WCHAR log_b[] = L"C:\\ktm\\guest_tm_b.blf";
    HANDLE tm = pCreateTransactionManager(NULL, log_a, 0, 0);
    CHECK(tm != INVALID_HANDLE_VALUE);
    CHECK(pCreateTransactionManager(NULL, log_a, 0, 0) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_ALREADY_EXISTS);

    BYTE id_raw[20];
    memset(id_raw, 0xAA, sizeof(id_raw));
    CHECK(pGetTransactionManagerId(tm, (LPGUID)(id_raw + 1)));
    CHECK(id_raw[0] == 0xAA && id_raw[17] == 0xAA);
    GUID tm_id;
    memcpy(&tm_id, id_raw + 1, sizeof(tm_id));

    HANDLE tm_log = pOpenTransactionManager(log_a, 0, 0);
    HANDLE tm_by_id = pOpenTransactionManagerById((LPGUID)(id_raw + 1), 0, 0);
    CHECK(tm_log != INVALID_HANDLE_VALUE && tm_by_id != INVALID_HANDLE_VALUE);

    CHECK(pRecoverTransactionManager(tm));
    LARGE_INTEGER target;
    target.QuadPart = 100;
    CHECK(pRollforwardTransactionManager(tm, &target));
    LARGE_INTEGER read_clk;
    read_clk.QuadPart = 0;
    CHECK(pGetCurrentClockTransactionManager(tm_by_id, &read_clk) && read_clk.QuadPart == 100);
    LARGE_INTEGER back;
    back.QuadPart = 50;
    CHECK(!pRollforwardTransactionManager(tm, &back) && GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(pRenameTransactionManager(log_b, &tm_id));
    CHECK(pOpenTransactionManager(log_a, 0, 0) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_TRANSACTIONMANAGER_NOT_FOUND);
    HANDLE tm_renamed = pOpenTransactionManager(log_b, 0, 0);
    CHECK(tm_renamed != INVALID_HANDLE_VALUE);

    CHECK(CloseHandle(tm_renamed));
    CHECK(CloseHandle(tm_by_id));
    CHECK(CloseHandle(tm_log));
    CHECK(CloseHandle(tm));
    CHECK(pOpenTransactionManagerById(&tm_id, 0, 0) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_TRANSACTIONMANAGER_NOT_FOUND);
    return 0;
}

static int check_2pc_and_superior_async(HMODULE ktm) {
    KTM_API(CreateTransactionManager);
    KTM_API(RecoverTransactionManager);
    KTM_API(CreateResourceManager);
    KTM_API(OpenResourceManager);
    KTM_API(RecoverResourceManager);
    KTM_API(SetResourceManagerCompletionPort);
    KTM_API(GetNotificationResourceManager);
    KTM_API(GetNotificationResourceManagerAsync);
    KTM_API(CreateTransaction);
    KTM_API(CommitTransactionAsync);
    KTM_API(GetTransactionInformation);
    KTM_API(CreateEnlistment);
    KTM_API(OpenEnlistment);
    KTM_API(GetEnlistmentId);
    KTM_API(SetEnlistmentRecoveryInformation);
    KTM_API(GetEnlistmentRecoveryInformation);
    KTM_API(RecoverEnlistment);
    KTM_API(PrePrepareEnlistment);
    KTM_API(PrePrepareComplete);
    KTM_API(PrepareEnlistment);
    KTM_API(PrepareComplete);
    KTM_API(CommitEnlistment);
    KTM_API(CommitComplete);
    KTM_API(RollbackEnlistment);
    KTM_API(RollbackComplete);
    KTM_API(ReadOnlyEnlistment);
    KTM_API(SinglePhaseReject);

    HANDLE tm = pCreateTransactionManager(NULL, NULL, TRANSACTION_MANAGER_VOLATILE, 0);
    CHECK(tm != INVALID_HANDLE_VALUE && pRecoverTransactionManager(tm));

    GUID rm1_id = {0x44444444u, 0x1111u, 0x2222u, {1, 0, 0, 0, 0, 0, 0, 1}};
    GUID rm2_id = {0x55555555u, 0x1111u, 0x2222u, {2, 0, 0, 0, 0, 0, 0, 2}};
    HANDLE rm1 = pCreateResourceManager(NULL, &rm1_id, RESOURCE_MANAGER_VOLATILE, tm, L"GuestRM1");
    HANDLE rm2 = pCreateResourceManager(NULL, &rm2_id, RESOURCE_MANAGER_VOLATILE, tm, L"GuestRM2");
    CHECK(rm1 != INVALID_HANDLE_VALUE && rm2 != INVALID_HANDLE_VALUE);

    HANDLE rm1_open = pOpenResourceManager(0, tm, &rm1_id);
    CHECK(rm1_open != INVALID_HANDLE_VALUE && CloseHandle(rm1_open));

    // Recovery loop delivers TRANSACTION_NOTIFY_LAST_RECOVER to odd-aligned buffer.
    CHECK(pRecoverResourceManager(rm1));
    BYTE raw_n[48];
    memset(raw_n, 0xCC, sizeof(raw_n));
    ULONG ret_len = 0;
    CHECK(!pGetNotificationResourceManager(rm1, (PTRANSACTION_NOTIFICATION)(raw_n + 1), 8, 0, &ret_len));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && ret_len == sizeof(TRANSACTION_NOTIFICATION));
    CHECK(pGetNotificationResourceManager(rm1, (PTRANSACTION_NOTIFICATION)(raw_n + 1), 40, 0, &ret_len));
    CHECK(ret_len == sizeof(TRANSACTION_NOTIFICATION) && raw_n[0] == 0xCC && raw_n[1 + sizeof(TRANSACTION_NOTIFICATION)] == 0xCC);
    TRANSACTION_NOTIFICATION n;
    memcpy(&n, raw_n + 1, sizeof(n));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_LAST_RECOVER);
    CHECK(!pGetNotificationResourceManager(rm1, (PTRANSACTION_NOTIFICATION)(raw_n + 1), 40, 0, &ret_len));
    CHECK(GetLastError() == WAIT_TIMEOUT);

    // 2PC: PrePrepare -> Prepare (RM2 votes ReadOnly) -> Commit + recovery info blob.
    HANDLE tx = pCreateTransaction(NULL, NULL, 0, 0, 0, 0, L"Guest2PC");
    CHECK(tx != INVALID_HANDLE_VALUE);
    ULONG mask1 = TRANSACTION_NOTIFY_PREPREPARE | TRANSACTION_NOTIFY_PREPARE |
                  TRANSACTION_NOTIFY_COMMIT | TRANSACTION_NOTIFY_ROLLBACK;
    ULONG mask2 = TRANSACTION_NOTIFY_PREPARE | TRANSACTION_NOTIFY_COMMIT | TRANSACTION_NOTIFY_ROLLBACK;
    HANDLE en1 = pCreateEnlistment(NULL, rm1, tx, mask1, 0, (PVOID)(ULONG_PTR)0x1001);
    HANDLE en2 = pCreateEnlistment(NULL, rm2, tx, mask2, 0, (PVOID)(ULONG_PTR)0x2002);
    CHECK(en1 != INVALID_HANDLE_VALUE && en2 != INVALID_HANDLE_VALUE);

    BYTE eid_raw[20];
    memset(eid_raw, 0x33, sizeof(eid_raw));
    CHECK(pGetEnlistmentId(en1, (LPGUID)(eid_raw + 1)));
    CHECK(eid_raw[0] == 0x33 && eid_raw[17] == 0x33);
    HANDLE en1_open = pOpenEnlistment(0, rm1, (LPGUID)(eid_raw + 1));
    CHECK(en1_open != INVALID_HANDLE_VALUE);

    const char blob[] = "GUEST-KTM-RECOVERY";
    CHECK(pSetEnlistmentRecoveryInformation(en1, (ULONG)(sizeof(blob) - 1), (PVOID)blob));
    BYTE rbuf[32];
    memset(rbuf, 0x77, sizeof(rbuf));
    ULONG used = 0;
    CHECK(!pGetEnlistmentRecoveryInformation(en1_open, 4, rbuf + 1, &used));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && used == sizeof(blob) - 1);
    CHECK(pGetEnlistmentRecoveryInformation(en1_open, 30, rbuf + 1, &used));
    CHECK(used == sizeof(blob) - 1 && rbuf[0] == 0x77 && !memcmp(rbuf + 1, blob, sizeof(blob) - 1));
    CHECK(CloseHandle(en1_open));

    CHECK(pCommitTransactionAsync(tx));
    CHECK(pGetNotificationResourceManager(rm1, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_PREPREPARE && (ULONG_PTR)n.TransactionKey == 0x1001);
    CHECK(pPrePrepareComplete(en1, NULL));

    CHECK(pGetNotificationResourceManager(rm1, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_PREPARE);
    CHECK(pGetNotificationResourceManager(rm2, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_PREPARE);
    CHECK(pReadOnlyEnlistment(en2, NULL));
    CHECK(pPrepareComplete(en1, NULL));

    CHECK(pGetNotificationResourceManager(rm1, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_COMMIT);
    CHECK(!pGetNotificationResourceManager(rm2, &n, sizeof(n), 0, &ret_len) && GetLastError() == WAIT_TIMEOUT);
    CHECK(pCommitComplete(en1, NULL));

    DWORD outcome = 0;
    CHECK(pGetTransactionInformation(tx, &outcome, NULL, NULL, NULL, 0, NULL) && outcome == 2);
    CHECK(pRecoverEnlistment(en1, (PVOID)(ULONG_PTR)0x7777));
    CHECK(pGetNotificationResourceManager(rm1, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_COMMIT && (ULONG_PTR)n.TransactionKey == 0x7777);

    CHECK(CloseHandle(en1) && CloseHandle(en2) && CloseHandle(tx));

    // Single-phase commit -> SinglePhaseReject -> Prepare -> Commit.
    HANDLE tx_sp = pCreateTransaction(NULL, NULL, 0, 0, 0, 0, NULL);
    HANDLE en_sp = pCreateEnlistment(NULL, rm1, tx_sp,
        TRANSACTION_NOTIFY_SINGLE_PHASE_COMMIT | TRANSACTION_NOTIFY_PREPARE |
        TRANSACTION_NOTIFY_COMMIT | TRANSACTION_NOTIFY_ROLLBACK,
        0, (PVOID)(ULONG_PTR)0x3003);
    CHECK(tx_sp != INVALID_HANDLE_VALUE && en_sp != INVALID_HANDLE_VALUE);
    CHECK(pCommitTransactionAsync(tx_sp));
    CHECK(pGetNotificationResourceManager(rm1, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_SINGLE_PHASE_COMMIT);
    CHECK(pSinglePhaseReject(en_sp, NULL));
    CHECK(pGetNotificationResourceManager(rm1, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_PREPARE);
    CHECK(pPrepareComplete(en_sp, NULL));
    CHECK(pGetNotificationResourceManager(rm1, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_COMMIT);
    CHECK(pCommitComplete(en_sp, NULL));
    CHECK(CloseHandle(en_sp) && CloseHandle(tx_sp));

    // Superior TM + IOCP + GetNotificationResourceManagerAsync + RollbackEnlistment + CommitEnlistment.
    HANDLE iocp = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 1);
    CHECK(iocp != NULL);
    CHECK(pSetResourceManagerCompletionPort(rm2, iocp, (ULONG_PTR)0xDEADBEEF));

    HANDLE tx_sup = pCreateTransaction(NULL, NULL, 0, 0, 0, 0, NULL);
    ULONG sup_mask = TRANSACTION_NOTIFY_COMMIT_REQUEST | TRANSACTION_NOTIFY_PREPREPARE_COMPLETE |
                     TRANSACTION_NOTIFY_PREPARE_COMPLETE | TRANSACTION_NOTIFY_COMMIT_COMPLETE |
                     TRANSACTION_NOTIFY_ROLLBACK_COMPLETE;
    HANDLE en_sup = pCreateEnlistment(NULL, rm1, tx_sup, sup_mask, ENLISTMENT_SUPERIOR, (PVOID)(ULONG_PTR)0x5001);
    HANDLE en_sub = pCreateEnlistment(NULL, rm2, tx_sup, mask1, 0, (PVOID)(ULONG_PTR)0x5002);
    CHECK(en_sup != INVALID_HANDLE_VALUE && en_sub != INVALID_HANDLE_VALUE);
    CHECK(pCreateEnlistment(NULL, rm1, tx_sup, sup_mask, ENLISTMENT_SUPERIOR, NULL) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_TRANSACTION_SUPERIOR_EXISTS);
    CHECK(!pPrePrepareEnlistment(en_sub, NULL) && GetLastError() == ERROR_ENLISTMENT_NOT_SUPERIOR);

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    OVERLAPPED ov;
    memset(&ov, 0, sizeof(ov));
    ov.hEvent = ev;
    TRANSACTION_NOTIFICATION async_n;
    memset(&async_n, 0, sizeof(async_n));
    ULONG async_len = 0;
    CHECK(!pGetNotificationResourceManagerAsync(rm2, &async_n, sizeof(async_n), &async_len, &ov));
    CHECK(GetLastError() == ERROR_IO_PENDING);

    CHECK(pPrePrepareEnlistment(en_sup, NULL));
    CHECK(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);
    CHECK(async_len == sizeof(async_n) && async_n.TransactionNotification == TRANSACTION_NOTIFY_PREPREPARE);
    CHECK((ULONG_PTR)async_n.TransactionKey == 0x5002);

    DWORD qbytes = 0;
    ULONG_PTR qkey = 0;
    LPOVERLAPPED qov = NULL;
    CHECK(GetQueuedCompletionStatus(iocp, &qbytes, &qkey, &qov, 0));
    CHECK(qbytes == sizeof(async_n) && qkey == (ULONG_PTR)0xDEADBEEF && qov == &ov);

    CHECK(pPrePrepareComplete(en_sub, NULL));
    CHECK(pGetNotificationResourceManager(rm1, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_PREPREPARE_COMPLETE);
    CHECK(pPrepareEnlistment(en_sup, NULL));
    CHECK(pGetNotificationResourceManager(rm2, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_PREPARE);
    CHECK(pPrepareComplete(en_sub, NULL));
    CHECK(pGetNotificationResourceManager(rm1, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_PREPARE_COMPLETE);

    CHECK(pRollbackEnlistment(en_sup, NULL));
    CHECK(pGetNotificationResourceManager(rm2, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_ROLLBACK);
    CHECK(pRollbackComplete(en_sub, NULL));
    CHECK(pGetNotificationResourceManager(rm1, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_ROLLBACK_COMPLETE);
    CHECK(CloseHandle(en_sub) && CloseHandle(en_sup) && CloseHandle(tx_sup));

    HANDLE tx_sup2 = pCreateTransaction(NULL, NULL, 0, 0, 0, 0, NULL);
    HANDLE en_sup2 = pCreateEnlistment(NULL, rm1, tx_sup2, sup_mask, ENLISTMENT_SUPERIOR, (PVOID)(ULONG_PTR)0x6001);
    HANDLE en_sub2 = pCreateEnlistment(NULL, rm2, tx_sup2, mask1, 0, (PVOID)(ULONG_PTR)0x6002);
    CHECK(pCommitEnlistment(en_sup2, NULL));
    CHECK(pGetNotificationResourceManager(rm2, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_COMMIT);
    CHECK(pCommitComplete(en_sub2, NULL));
    CHECK(pGetNotificationResourceManager(rm1, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_COMMIT_COMPLETE);

    CHECK(CloseHandle(en_sub2) && CloseHandle(en_sup2) && CloseHandle(tx_sup2));
    CHECK(CloseHandle(ev) && CloseHandle(iocp));
    CHECK(CloseHandle(rm2) && CloseHandle(rm1) && CloseHandle(tm));
    return 0;
}

typedef struct {
    HMODULE ktm;
    HANDLE tx;
    BOOL is_commit;
    volatile LONG done;
    BOOL ok;
    DWORD err;
} SyncTxWork;

static DWORD WINAPI sync_tx_worker(LPVOID arg) {
    SyncTxWork *w = (SyncTxWork *)arg;
    __typeof__(&CommitTransaction) pCommitTransaction =
        (__typeof__(&CommitTransaction))(void *)GetProcAddress(w->ktm, "CommitTransaction");
    __typeof__(&RollbackTransaction) pRollbackTransaction =
        (__typeof__(&RollbackTransaction))(void *)GetProcAddress(w->ktm, "RollbackTransaction");
    if (!pCommitTransaction || !pRollbackTransaction) {
        w->ok = FALSE;
        w->err = ERROR_PROC_NOT_FOUND;
        InterlockedExchange(&w->done, 1);
        return 1;
    }
    w->ok = w->is_commit ? pCommitTransaction(w->tx) : pRollbackTransaction(w->tx);
    w->err = GetLastError();
    InterlockedExchange(&w->done, 1);
    return 0;
}

static int check_review_regressions(HMODULE ktm) {
    KTM_API(CreateTransactionManager);
    KTM_API(OpenTransactionManager);
    KTM_API(OpenTransactionManagerById);
    KTM_API(GetTransactionManagerId);
    KTM_API(GetCurrentClockTransactionManager);
    KTM_API(RollforwardTransactionManager);
    KTM_API(RenameTransactionManager);
    KTM_API(CreateResourceManager);
    KTM_API(RecoverResourceManager);
    KTM_API(SetResourceManagerCompletionPort);
    KTM_API(GetNotificationResourceManager);
    KTM_API(GetNotificationResourceManagerAsync);
    KTM_API(CreateTransaction);
    KTM_API(GetTransactionId);
    KTM_API(CommitTransactionAsync);
    KTM_API(RollbackTransactionAsync);
    KTM_API(GetTransactionInformation);
    KTM_API(CreateEnlistment);
    KTM_API(GetEnlistmentId);
    KTM_API(RecoverEnlistment);
    KTM_API(PrePrepareEnlistment);
    KTM_API(PrePrepareComplete);
    KTM_API(PrepareEnlistment);
    KTM_API(PrepareComplete);
    KTM_API(CommitEnlistment);
    KTM_API(CommitComplete);
    KTM_API(RollbackEnlistment);
    KTM_API(RollbackComplete);
    KTM_API(ReadOnlyEnlistment);

    // 1. Reject unavailable/invalid TM, RM, and Transaction options.
    CHECK(pCreateTransactionManager(NULL, L"C:\\ktm\\guest_bad_opt.blf", 0, 1) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pCreateTransactionManager(NULL, L"C:\\ktm\\guest_bad_opt.blf",
          TRANSACTION_MANAGER_CORRUPT_FOR_RECOVERY, 0) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pCreateTransactionManager(NULL, L"C:\\ktm\\guest_bad_opt.blf",
          TRANSACTION_MANAGER_COMMIT_SYSTEM_VOLUME, 0) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(pCreateTransaction(NULL, NULL, 0x2, 0, 0, 0, NULL) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // 2. Durable TM survives close for OpenTransactionManager(LogFileName) and closed RenameTransactionManager.
    WCHAR dlog_a[] = L"C:\\ktm\\guest_reopen_a.blf";
    WCHAR dlog_b[] = L"C:\\ktm\\guest_reopen_b.blf";
    HANDLE dtm = pCreateTransactionManager(NULL, dlog_a, 0, 0);
    CHECK(dtm != INVALID_HANDLE_VALUE);
    GUID dtm_id;
    CHECK(pGetTransactionManagerId(dtm, &dtm_id));
    LARGE_INTEGER target_clk;
    target_clk.QuadPart = 88;
    CHECK(pRollforwardTransactionManager(dtm, &target_clk));
    CHECK(pOpenTransactionManager(dlog_a, 0, 1) == INVALID_HANDLE_VALUE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pOpenTransactionManagerById(&dtm_id, 0, 1) == INVALID_HANDLE_VALUE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(CloseHandle(dtm));

    CHECK(pOpenTransactionManagerById(&dtm_id, 0, 0) == INVALID_HANDLE_VALUE && GetLastError() == ERROR_TRANSACTIONMANAGER_NOT_FOUND);
    CHECK(pCreateTransactionManager(NULL, dlog_a, 0, 0) == INVALID_HANDLE_VALUE && GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(pRenameTransactionManager(dlog_b, &dtm_id));
    HANDLE dtm2 = pOpenTransactionManager(dlog_b, 0, 0);
    CHECK(dtm2 != INVALID_HANDLE_VALUE);
    GUID dtm2_id;
    CHECK(pGetTransactionManagerId(dtm2, &dtm2_id) && memcmp(&dtm_id, &dtm2_id, sizeof(GUID)) == 0);
    LARGE_INTEGER dtm2_clk;
    dtm2_clk.QuadPart = 0;
    CHECK(pGetCurrentClockTransactionManager(dtm2, &dtm2_clk) && dtm2_clk.QuadPart == 88);

    GUID crm_id = {0x70000001u, 0x1000u, 0x2000u, {1, 2, 3, 4, 5, 6, 7, 8}};
    CHECK(pCreateResourceManager(NULL, &crm_id, RESOURCE_MANAGER_COMMUNICATION, dtm2, NULL) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    // 3. Invalid high bit in notification mask, cross-TM enlistment, double IOCP bind, active RecoverEnlistment.
    HANDLE tm_other = pCreateTransactionManager(NULL, NULL, TRANSACTION_MANAGER_VOLATILE, 0);
    CHECK(tm_other != INVALID_HANDLE_VALUE);
    GUID rma_id = {0x70000002u, 0x1000u, 0x2000u, {1, 0, 0, 0, 0, 0, 0, 2}};
    GUID rmb_id = {0x70000003u, 0x1000u, 0x2000u, {1, 0, 0, 0, 0, 0, 0, 3}};
    GUID rms_id = {0x70000004u, 0x1000u, 0x2000u, {1, 0, 0, 0, 0, 0, 0, 4}};
    HANDLE rm_a = pCreateResourceManager(NULL, &rma_id, RESOURCE_MANAGER_VOLATILE, dtm2, NULL);
    HANDLE rm_sup = pCreateResourceManager(NULL, &rms_id, RESOURCE_MANAGER_VOLATILE, dtm2, NULL);
    HANDLE rm_b = pCreateResourceManager(NULL, &rmb_id, RESOURCE_MANAGER_VOLATILE, tm_other, NULL);
    CHECK(rm_a != INVALID_HANDLE_VALUE && rm_sup != INVALID_HANDLE_VALUE && rm_b != INVALID_HANDLE_VALUE);

    HANDLE iocp1 = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 1);
    HANDLE iocp2 = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 1);
    CHECK(iocp1 && iocp2);
    CHECK(pSetResourceManagerCompletionPort(rm_a, iocp1, (ULONG_PTR)0x1234));
    CHECK(!pSetResourceManagerCompletionPort(rm_a, iocp2, (ULONG_PTR)0x5678));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    ULONG sup_mask = TRANSACTION_NOTIFY_COMMIT_REQUEST | TRANSACTION_NOTIFY_PREPREPARE_COMPLETE |
                     TRANSACTION_NOTIFY_PREPARE_COMPLETE | TRANSACTION_NOTIFY_COMMIT_COMPLETE |
                     TRANSACTION_NOTIFY_ROLLBACK_COMPLETE;
    ULONG sub_mask = TRANSACTION_NOTIFY_PREPREPARE | TRANSACTION_NOTIFY_PREPARE |
                     TRANSACTION_NOTIFY_COMMIT | TRANSACTION_NOTIFY_ROLLBACK;

    HANDLE tx1 = pCreateTransaction(NULL, NULL, 0, 0, 0, 0, NULL);
    CHECK(tx1 != INVALID_HANDLE_VALUE);
    CHECK(pCreateEnlistment(NULL, rm_a, tx1, TRANSACTION_NOTIFY_PREPARE | 0x80000000u, 0, NULL) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    HANDLE en_sup = pCreateEnlistment(NULL, rm_sup, tx1, sup_mask, ENLISTMENT_SUPERIOR, (PVOID)(ULONG_PTR)0x11);
    HANDLE en_a = pCreateEnlistment(NULL, rm_a, tx1, sub_mask, 0, (PVOID)(ULONG_PTR)0x22);
    HANDLE en_ro = pCreateEnlistment(NULL, rm_a, tx1, sub_mask, 0, (PVOID)(ULONG_PTR)0x23);
    CHECK(en_sup != INVALID_HANDLE_VALUE && en_a != INVALID_HANDLE_VALUE && en_ro != INVALID_HANDLE_VALUE);
    CHECK(pCreateEnlistment(NULL, rm_b, tx1, sub_mask, 0, NULL) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    TRANSACTION_NOTIFICATION n;
    ULONG ret_len = 0;
    CHECK(!pRecoverEnlistment(en_a, (PVOID)(ULONG_PTR)0x9001));
    CHECK(GetLastError() == ERROR_TRANSACTION_REQUEST_NOT_VALID);
    CHECK(!pGetNotificationResourceManager(rm_a, &n, sizeof(n), 0, &ret_len) && GetLastError() == WAIT_TIMEOUT);

    // 4. CommitRequested prevents duplicate CommitTransactionAsync and late CreateEnlistment.
    CHECK(pCommitTransactionAsync(tx1));
    CHECK(pGetNotificationResourceManager(rm_sup, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_COMMIT_REQUEST);
    CHECK(!pCommitTransactionAsync(tx1) && GetLastError() == ERROR_TRANSACTION_REQUEST_NOT_VALID);
    CHECK(!pGetNotificationResourceManager(rm_sup, &n, sizeof(n), 0, &ret_len) && GetLastError() == WAIT_TIMEOUT);
    CHECK(pCreateEnlistment(NULL, rm_a, tx1, sub_mask, 0, NULL) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_TRANSACTION_NOT_ACTIVE);

    // 5. 2PC RollbackEnlistment guards (Prepared / ReadOnly / CommitSent / Committed) + Prepared RecoverEnlistment + undersized async RECOVER.
    CHECK(pPrepareEnlistment(en_sup, NULL));
    CHECK(pGetNotificationResourceManager(rm_a, &n, sizeof(n), 0, &ret_len) && n.TransactionNotification == TRANSACTION_NOTIFY_PREPARE);
    CHECK(pGetNotificationResourceManager(rm_a, &n, sizeof(n), 0, &ret_len) && n.TransactionNotification == TRANSACTION_NOTIFY_PREPARE);
    CHECK(pReadOnlyEnlistment(en_ro, NULL));
    CHECK(pPrepareComplete(en_a, NULL));
    CHECK(pGetNotificationResourceManager(rm_sup, &n, sizeof(n), 0, &ret_len) && n.TransactionNotification == TRANSACTION_NOTIFY_PREPARE_COMPLETE);

    CHECK(!pRollbackEnlistment(en_a, NULL) && GetLastError() == ERROR_TRANSACTION_REQUEST_NOT_VALID);
    CHECK(!pRollbackEnlistment(en_ro, NULL) && GetLastError() == ERROR_TRANSACTION_REQUEST_NOT_VALID);

    // Prepared enlistment can call RecoverEnlistment -> TRANSACTION_NOTIFY_INDOUBT.
    CHECK(pRecoverEnlistment(en_a, (PVOID)(ULONG_PTR)0x9002));
    CHECK(pGetNotificationResourceManager(rm_a, &n, sizeof(n), 0, &ret_len));
    CHECK(n.TransactionNotification == TRANSACTION_NOTIFY_INDOUBT && (ULONG_PTR)n.TransactionKey == 0x9002);

    // Undersized pending async buffer (32 bytes) fails with ERROR_INSUFFICIENT_BUFFER (64) on TRANSACTION_NOTIFY_RECOVER.
    GUID tx1_uow, en_a_id;
    CHECK(pGetTransactionId(tx1, &tx1_uow));
    CHECK(pGetEnlistmentId(en_a, &en_a_id));
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    OVERLAPPED ov;
    memset(&ov, 0, sizeof(ov));
    ov.hEvent = ev;
    BYTE small_buf[32];
    ULONG small_ret = 0;
    CHECK(!pGetNotificationResourceManagerAsync(rm_a, (PTRANSACTION_NOTIFICATION)small_buf, sizeof(small_buf), &small_ret, &ov));
    CHECK(GetLastError() == ERROR_IO_PENDING);

    CHECK(pRecoverResourceManager(rm_a));
    CHECK(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);
    DWORD ov_bytes = 0;
    CHECK(!GetOverlappedResult(rm_a, &ov, &ov_bytes, FALSE) && GetLastError() == ERROR_INSUFFICIENT_BUFFER && ov_bytes == 64 && small_ret == 64);

    DWORD qbytes = 0;
    ULONG_PTR qkey = 0;
    LPOVERLAPPED qov = NULL;
    CHECK(!GetQueuedCompletionStatus(iocp1, &qbytes, &qkey, &qov, 0));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && qbytes == 64 && qkey == (ULONG_PTR)0x1234 && qov == &ov);

    BYTE big_buf[64];
    ULONG big_ret = 0;
    OVERLAPPED ov2;
    memset(&ov2, 0, sizeof(ov2));
    ov2.hEvent = ev;
    CHECK(pGetNotificationResourceManagerAsync(rm_a, (PTRANSACTION_NOTIFICATION)big_buf, sizeof(big_buf), &big_ret, &ov2));
    CHECK(big_ret == 64);
    TRANSACTION_NOTIFICATION rec_hdr;
    memcpy(&rec_hdr, big_buf, sizeof(rec_hdr));
    CHECK(rec_hdr.TransactionNotification == TRANSACTION_NOTIFY_RECOVER && rec_hdr.ArgumentLength == 32);
    CHECK(memcmp(big_buf + 32, &en_a_id, sizeof(GUID)) == 0 && memcmp(big_buf + 48, &tx1_uow, sizeof(GUID)) == 0);
    CHECK(GetQueuedCompletionStatus(iocp1, &qbytes, &qkey, &qov, 0) && qbytes == 64 && qov == &ov2);
    CHECK(pGetNotificationResourceManager(rm_a, &n, sizeof(n), 0, &ret_len) && n.TransactionNotification == TRANSACTION_NOTIFY_LAST_RECOVER);

    // CancelIoEx completes pending async receive with ERROR_OPERATION_ABORTED.
    OVERLAPPED ov_c;
    memset(&ov_c, 0, sizeof(ov_c));
    ov_c.hEvent = ev;
    CHECK(!pGetNotificationResourceManagerAsync(rm_a, (PTRANSACTION_NOTIFICATION)big_buf, sizeof(big_buf), &big_ret, &ov_c));
    CHECK(GetLastError() == ERROR_IO_PENDING);
    CHECK(CancelIoEx(rm_a, &ov_c));
    CHECK(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);
    CHECK(!GetOverlappedResult(rm_a, &ov_c, &ov_bytes, FALSE) && GetLastError() == ERROR_OPERATION_ABORTED);
    CHECK(!GetQueuedCompletionStatus(iocp1, &qbytes, &qkey, &qov, 0) && GetLastError() == ERROR_OPERATION_ABORTED && qov == &ov_c);
    CHECK(!CancelIoEx(rm_a, &ov_c) && GetLastError() == ERROR_NOT_FOUND);

    // CommitEnlistment succeeds after rejected subordinate RollbackEnlistment; CommitSent/Committed reject RollbackEnlistment.
    CHECK(pCommitEnlistment(en_sup, NULL));
    CHECK(pGetNotificationResourceManager(rm_a, &n, sizeof(n), 0, &ret_len) && n.TransactionNotification == TRANSACTION_NOTIFY_COMMIT);
    CHECK(!pRollbackEnlistment(en_a, NULL) && GetLastError() == ERROR_TRANSACTION_REQUEST_NOT_VALID);
    CHECK(pCommitComplete(en_a, NULL));
    CHECK(!pRollbackEnlistment(en_a, NULL) && GetLastError() == ERROR_TRANSACTION_REQUEST_NOT_VALID);
    CHECK(pGetNotificationResourceManager(rm_sup, &n, sizeof(n), 0, &ret_len) && n.TransactionNotification == TRANSACTION_NOTIFY_COMMIT_COMPLETE);
    CHECK(CloseHandle(en_ro) && CloseHandle(en_a) && CloseHandle(en_sup) && CloseHandle(tx1));

    // 6. Async vs Synchronous RollbackTransaction and Synchronous CommitTransaction.
    HANDLE tx_async_rb = pCreateTransaction(NULL, NULL, 0, 0, 0, 0, NULL);
    HANDLE en_async_rb = pCreateEnlistment(NULL, rm_b, tx_async_rb, sub_mask, 0, (PVOID)(ULONG_PTR)0x401);
    CHECK(tx_async_rb != INVALID_HANDLE_VALUE && en_async_rb != INVALID_HANDLE_VALUE);
    CHECK(pRollbackTransactionAsync(tx_async_rb));
    CHECK(WaitForSingleObject(tx_async_rb, 0) == WAIT_TIMEOUT);
    CHECK(pGetNotificationResourceManager(rm_b, &n, sizeof(n), 0, &ret_len) && n.TransactionNotification == TRANSACTION_NOTIFY_ROLLBACK);
    CHECK(!pRollbackEnlistment(en_async_rb, NULL) && GetLastError() == ERROR_TRANSACTION_REQUEST_NOT_VALID);
    CHECK(pRollbackComplete(en_async_rb, NULL));
    CHECK(WaitForSingleObject(tx_async_rb, 0) == WAIT_OBJECT_0);
    CHECK(CloseHandle(en_async_rb) && CloseHandle(tx_async_rb));

    HANDLE tx_sync_rb = pCreateTransaction(NULL, NULL, 0, 0, 0, 0, NULL);
    HANDLE en_sync_rb = pCreateEnlistment(NULL, rm_b, tx_sync_rb, sub_mask, 0, (PVOID)(ULONG_PTR)0x402);
    SyncTxWork rb_work = { ktm, tx_sync_rb, FALSE, 0, FALSE, 0 };
    HANDLE th_rb = CreateThread(NULL, 0, sync_tx_worker, &rb_work, 0, NULL);
    CHECK(th_rb != NULL);
    CHECK(pGetNotificationResourceManager(rm_b, &n, sizeof(n), 5000, &ret_len) && n.TransactionNotification == TRANSACTION_NOTIFY_ROLLBACK);
    Sleep(15);
    CHECK(InterlockedCompareExchange(&rb_work.done, 0, 0) == 0);
    CHECK(pRollbackComplete(en_sync_rb, NULL));
    CHECK(WaitForSingleObject(th_rb, 5000) == WAIT_OBJECT_0);
    CHECK(rb_work.ok == TRUE && WaitForSingleObject(tx_sync_rb, 0) == WAIT_OBJECT_0);
    CHECK(CloseHandle(th_rb) && CloseHandle(en_sync_rb) && CloseHandle(tx_sync_rb));

    HANDLE tx_sync_cm = pCreateTransaction(NULL, NULL, 0, 0, 0, 0, NULL);
    HANDLE en_sync_cm = pCreateEnlistment(NULL, rm_b, tx_sync_cm,
        TRANSACTION_NOTIFY_PREPARE | TRANSACTION_NOTIFY_COMMIT | TRANSACTION_NOTIFY_ROLLBACK,
        0, (PVOID)(ULONG_PTR)0x403);
    SyncTxWork cm_work = { ktm, tx_sync_cm, TRUE, 0, FALSE, 0 };
    HANDLE th_cm = CreateThread(NULL, 0, sync_tx_worker, &cm_work, 0, NULL);
    CHECK(th_cm != NULL);
    CHECK(pGetNotificationResourceManager(rm_b, &n, sizeof(n), 5000, &ret_len) && n.TransactionNotification == TRANSACTION_NOTIFY_PREPARE);
    CHECK(pPrepareComplete(en_sync_cm, NULL));
    CHECK(pGetNotificationResourceManager(rm_b, &n, sizeof(n), 5000, &ret_len) && n.TransactionNotification == TRANSACTION_NOTIFY_COMMIT);
    Sleep(15);
    CHECK(InterlockedCompareExchange(&cm_work.done, 0, 0) == 0);
    CHECK(pCommitComplete(en_sync_cm, NULL));
    CHECK(WaitForSingleObject(th_cm, 5000) == WAIT_OBJECT_0);
    CHECK(cm_work.ok == TRUE && WaitForSingleObject(tx_sync_cm, 0) == WAIT_OBJECT_0);
    CHECK(CloseHandle(th_cm) && CloseHandle(en_sync_cm) && CloseHandle(tx_sync_cm));

    // CloseHandle cancels pending async receive on rm_a cleanly.
    OVERLAPPED ov_close;
    memset(&ov_close, 0, sizeof(ov_close));
    ov_close.hEvent = ev;
    CHECK(!pGetNotificationResourceManagerAsync(rm_a, (PTRANSACTION_NOTIFICATION)big_buf, sizeof(big_buf), &big_ret, &ov_close));
    CHECK(GetLastError() == ERROR_IO_PENDING);
    CHECK(CloseHandle(rm_a));
    CHECK(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);
    CHECK(!GetOverlappedResult(INVALID_HANDLE_VALUE, &ov_close, &ov_bytes, FALSE) && GetLastError() == ERROR_OPERATION_ABORTED);

    CHECK(CloseHandle(ev) && CloseHandle(iocp2) && CloseHandle(iocp1));
    CHECK(CloseHandle(rm_b) && CloseHandle(rm_sup) && CloseHandle(tm_other) && CloseHandle(dtm2));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    _Static_assert(sizeof(TRANSACTION_NOTIFICATION) == 32, "Win64 TRANSACTION_NOTIFICATION");
    HMODULE ktm = LoadLibraryA("ktmw32.dll");
    CHECK(ktm && is_port_builtin(ktm));

    if (check_tm_lifecycle(ktm)) return 1;
    if (check_2pc_and_superior_async(ktm)) return 1;
    if (check_review_regressions(ktm)) return 1;

    puts("PASS transactions");
    return 0;
}
