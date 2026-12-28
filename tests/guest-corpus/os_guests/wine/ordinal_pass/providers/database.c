// Win64 guest test for ESENT backup/restore, external streaming backup,
// OS snapshot freeze/thaw, compaction, online defrag, stats, and diagnostics.
#undef _WIN32_WINNT
#include "check.h"
#include <esent.h>

#define API(fn) __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(dll, #fn); CHECK(p##fn)

typedef JET_ERR (JET_API *PFN_JetDefragment3W)(
    JET_SESID, JET_PCWSTR, JET_PCWSTR, unsigned long *, unsigned long *,
    JET_CALLBACK, const void *, JET_GRBIT);

typedef struct _LOCAL_THREADSTATS2 {
    unsigned long cbStruct;
    unsigned long cPageReferenced;
    unsigned long cPageRead;
    unsigned long cPagePreread;
    unsigned long cPageDirtied;
    unsigned long cPageRedirtied;
    unsigned long cLogRecord;
    unsigned long cbLogRecord;
    unsigned long long cusecPageCacheMiss;
    unsigned long cPageCacheMiss;
    unsigned long pad;
} LOCAL_THREADSTATS2;

static unsigned g_status_begin = 0;
static unsigned g_status_progress = 0;
static unsigned g_status_complete = 0;
static unsigned g_status_fail = 0;
static JET_SNP g_last_snp = 0;
static unsigned g_defrag_cb = 0;
static int g_defrag_ctx_tag = 0x55AA;
static JET_ERR g_defrag_reenter_rc = 0;
static __typeof__(&JetDefragmentA) g_pJetDefragmentA = NULL;
static __typeof__(&JetStopBackupInstance) g_pJetStopBackupInstance = NULL;
static JET_INSTANCE g_abort_inst = JET_instanceNil;

static JET_ERR JET_API status_cb(JET_SESID sesid, JET_SNP snp, JET_SNT snt, void *pv) {
    (void)sesid;
    g_last_snp = snp;
    if (snt == JET_sntBegin) {
        ++g_status_begin;
    } else if (snt == JET_sntProgress) {
        if (!pv) return JET_errInvalidParameter;
        JET_SNPROG *p = (JET_SNPROG *)pv;
        if (p->cbStruct != sizeof(JET_SNPROG) || p->cunitDone > p->cunitTotal) {
            return JET_errInvalidParameter;
        }
        ++g_status_progress;
    } else if (snt == JET_sntComplete) {
        ++g_status_complete;
    } else if (snt == JET_sntFail) {
        ++g_status_fail;
    }
    return JET_errSuccess;
}

static JET_ERR JET_API abort_backup_cb(JET_SESID sesid, JET_SNP snp, JET_SNT snt, void *pv) {
    (void)sesid; (void)snp; (void)pv;
    if (snt == JET_sntProgress) {
        ++g_status_progress;
        if (g_pJetStopBackupInstance && g_abort_inst != JET_instanceNil) {
            g_pJetStopBackupInstance(g_abort_inst);
        }
    } else if (snt == JET_sntFail) {
        ++g_status_fail;
    }
    return JET_errSuccess;
}

static JET_ERR JET_API defrag_cb(
    JET_SESID sesid, JET_DBID dbid, JET_TABLEID tableid, JET_CBTYP cbtyp,
    void *pvArg1, void *pvArg2, void *pvContext, JET_API_PTR ulUnused) {
    (void)tableid; (void)pvArg1; (void)pvArg2; (void)ulUnused;
    if (cbtyp != JET_cbtypOnlineDefragCompleted) return JET_errInvalidParameter;
    if (pvContext && pvContext != &g_defrag_ctx_tag) return JET_errInvalidParameter;
    if (g_pJetDefragmentA && dbid != JET_dbidNil) {
        g_defrag_reenter_rc = g_pJetDefragmentA(sesid, dbid, NULL, NULL, NULL, 1);
    }
    ++g_defrag_cb;
    return JET_errSuccess;
}

static void reset_status(void) {
    g_status_begin = 0;
    g_status_progress = 0;
    g_status_complete = 0;
    g_status_fail = 0;
    g_last_snp = 0;
}

int main(void) {
    HMODULE dll = LoadLibraryA("esent.dll");
    CHECK(dll != NULL);

    API(JetCreateInstanceA); API(JetInit); API(JetTerm);
    API(JetOpenTempTable);
    API(JetBeginSessionA); API(JetDupSession); API(JetEndSession);
    API(JetCreateDatabaseA); API(JetAttachDatabaseA); API(JetAttachDatabaseW);
    API(JetOpenDatabaseA); API(JetOpenDatabaseW); API(JetCloseDatabase);
    API(JetCreateTableA); API(JetOpenTableA); API(JetCloseTable);
    API(JetAddColumnA); API(JetCreateIndexA); API(JetPrepareUpdate); API(JetSetColumn);
    API(JetUpdate); API(JetDelete); API(JetRetrieveColumn); API(JetMove);
    API(JetBeginTransaction); API(JetCommitTransaction); API(JetRollback);
    API(JetGetLock); API(JetFreeBuffer); API(JetGetTableInfoA);

    API(JetBackupInstanceA); API(JetBackupInstanceW); API(JetStopBackupInstance);
    API(JetRestoreInstanceA); API(JetRestoreInstanceW);
    API(JetBeginExternalBackupInstance); API(JetEndExternalBackupInstance2);
    API(JetGetAttachInfoInstanceA); API(JetGetAttachInfoInstanceW);
    API(JetGetLogInfoInstance2W); API(JetGetTruncateLogInfoInstanceA);
    API(JetTruncateLogInstance);
    API(JetOpenFileInstanceA); API(JetReadFileInstance); API(JetCloseFileInstance);
    API(JetExternalRestore2W);

    API(JetOSSnapshotPrepare); API(JetOSSnapshotPrepareInstance);
    API(JetOSSnapshotFreezeA); API(JetOSSnapshotGetFreezeInfoW);
    API(JetOSSnapshotThaw); API(JetOSSnapshotTruncateLogInstance);
    API(JetOSSnapshotEnd); API(JetOSSnapshotAbort);

    API(JetCompactA); API(JetDefragmentA); API(JetDefragment2A);
    API(JetComputeStats); API(JetGetCursorInfo);
    API(JetGetInstanceMiscInfo); API(JetGetThreadStats);

    g_pJetDefragmentA = pJetDefragmentA;
    g_pJetStopBackupInstance = pJetStopBackupInstance;

    PFN_JetDefragment3W pJetDefragment3W =
        (PFN_JetDefragment3W)(void *)GetProcAddress(dll, "JetDefragment3W");
    CHECK(pJetDefragment3W != NULL);

    _Static_assert(sizeof(JET_THREADSTATS) == 32, "JET_THREADSTATS");
    _Static_assert(sizeof(LOCAL_THREADSTATS2) == 48, "JET_THREADSTATS2");
    _Static_assert(sizeof(JET_SIGNATURE) == 28, "JET_SIGNATURE");
    _Static_assert(sizeof(JET_LOGINFO_A) == 16, "JET_LOGINFO_A");
    _Static_assert(sizeof(JET_LOGINFO_W) == 20, "JET_LOGINFO_W");
    _Static_assert(sizeof(JET_SNPROG) == 12, "JET_SNPROG");

    CreateDirectoryA("C:\\EseTest", NULL);

    // 1. Seed source instance & database with a committed row.
    JET_INSTANCE inst = JET_instanceNil;
    JET_SESID s = JET_sesidNil, s2 = JET_sesidNil;
    JET_DBID db = 0;
    JET_TABLEID t = 0;
    LONG (WINAPI *set_resource)(JET_INSTANCE, ULONG, ULONG, ULONG_PTR) =
        (void *)GetProcAddress(dll, "JetSetResourceParam");
    CHECK(set_resource && !pJetCreateInstanceA(&inst, "WineEseSrc"));
    CHECK(!set_resource(inst, 5, 6, 1) && !pJetInit(&inst));
    CHECK(set_resource(inst, 5, 6, 2) == JET_errAlreadyInitialized);
    CHECK(!pJetBeginSessionA(inst, &s, NULL, NULL));
    CHECK(!pJetDupSession(s, &s2));
    LONG (WINAPI *usage)(JET_INSTANCE, ULONG, ULONG, ULONG_PTR *) =
        (void *)GetProcAddress(dll, "JetGetResourceParam");
    ULONG_PTR used = 0;
    CHECK(usage && !usage(inst, 7, 5, &used) && used == 2);
    CHECK(usage(inst, 7, 2, NULL) == JET_errInvalidParameter);
    CHECK(usage(inst, 5, 2, &used) == JET_errFeatureNotAvailable && used == 2);
    CHECK(!usage(inst, 7, 2, &used) && used == 0);
    CHECK(!pJetCreateDatabaseA(s, "C:\\EseTest\\live.edb", NULL, &db, 0));
    CHECK(!pJetCreateTableA(s, db, "Records", 0, 0, &t));
    JET_COLUMNDEF coldef = {0};
    coldef.cbStruct = sizeof(coldef);
    coldef.coltyp = JET_coltypLong;
    coldef.cbMax = 4;
    coldef.grbit = 1;
    JET_TABLEID temp = 0, other = 0;
    JET_COLUMNID tmp_col = 0;
    CHECK(!usage(inst, 5, 6, &used) && used == 1);
    CHECK(!pJetOpenTempTable(s, &coldef, 1, 0, &temp, &tmp_col));
    CHECK(!usage(inst, 7, 6, &used) && used == 1);
    CHECK(pJetOpenTempTable(s2, &coldef, 1, 0, &other, &tmp_col) == JET_errTooManySorts);
    CHECK(!other && !pJetCloseTable(s, temp));
    CHECK(!usage(inst, 7, 6, &used) && used == 0);
    CHECK(!pJetOpenTempTable(s2, &coldef, 1, 0, &other, &tmp_col));
    CHECK(!pJetCloseTable(s2, other));
    JET_COLUMNID col = 0;
    CHECK(!pJetAddColumnA(s, t, "Value", &coldef, NULL, 0, &col));
    CHECK(!pJetCreateIndexA(s, t, "ByVal", 0, "+Value\0", 8, 80));
    CHECK(!pJetBeginTransaction(s));
    CHECK(!pJetPrepareUpdate(s, t, 0));
    uint32_t expected_v1 = 0x2468ACE0u;
    CHECK(!pJetSetColumn(s, t, col, &expected_v1, 4, 0, NULL));
    CHECK(!pJetUpdate(s, t, NULL, 0, NULL));
    CHECK(!pJetCommitTransaction(s, 0));
    CHECK(!pJetMove(s, t, INT32_MIN, 0));

    // 2. Cursor conflict info, stats, thread stats (exact size + zeroed tail pad), signature.
    CHECK(!pJetGetCursorInfo(s, t, NULL, 0, 0));
    JET_DBID db_s2 = 0;
    JET_TABLEID t_s2 = 0;
    CHECK(!pJetOpenDatabaseA(s2, "C:\\EseTest\\live.edb", NULL, &db_s2, 0));
    CHECK(!pJetOpenTableA(s2, db_s2, "Records", NULL, 0, 0, &t_s2));
    CHECK(!usage(inst, 7, 2, &used) && used == 2);
    CHECK(!pJetMove(s2, t_s2, INT32_MIN, 0));
    CHECK(!pJetBeginTransaction(s2) && !pJetGetLock(s2, t_s2, 2));
    CHECK(pJetGetCursorInfo(s, t, NULL, 0, 0) == -1102);
    CHECK(!pJetRollback(s2, 0));
    CHECK(!pJetGetCursorInfo(s, t, NULL, 0, 0));

    unsigned char unaligned_ts[64];
    memset(unaligned_ts, 0xCC, sizeof(unaligned_ts));
    CHECK(pJetGetThreadStats(unaligned_ts + 1, 31) == JET_errInvalidBufferSize);
    CHECK(pJetGetThreadStats(unaligned_ts + 1, 40) == JET_errInvalidBufferSize);
    CHECK(pJetGetThreadStats(unaligned_ts + 1, 49) == JET_errInvalidBufferSize);
    CHECK(!pJetGetThreadStats(unaligned_ts + 1, 32));
    JET_THREADSTATS ts1;
    memcpy(&ts1, unaligned_ts + 1, sizeof(ts1));
    CHECK(ts1.cbStruct == 32 && unaligned_ts[0] == 0xCC && unaligned_ts[33] == 0xCC);
    JET_OBJECTINFO obj_before = {0}, obj_after = {0};
    CHECK(!pJetGetTableInfoA(s, t, &obj_before, sizeof(obj_before), 0) && obj_before.cPage == 0);
    CHECK(!pJetComputeStats(s, t));
    CHECK(!pJetGetTableInfoA(s, t, &obj_after, sizeof(obj_after), 0) && obj_after.cPage >= 1);
    memset(unaligned_ts, 0xCC, sizeof(unaligned_ts));
    CHECK(!pJetGetThreadStats(unaligned_ts + 1, 48));
    LOCAL_THREADSTATS2 ts2;
    memcpy(&ts2, unaligned_ts + 1, sizeof(ts2));
    CHECK(ts2.cbStruct == 48 && ts2.cPageReferenced > ts1.cPageReferenced);
    CHECK(ts2.pad == 0 && unaligned_ts[0] == 0xCC && unaligned_ts[49] == 0xCC);

    unsigned char unaligned_sig[32];
    memset(unaligned_sig, 0xAA, sizeof(unaligned_sig));
    CHECK(pJetGetInstanceMiscInfo(inst, unaligned_sig + 1, 27, 0) == JET_errInvalidBufferSize);
    CHECK(pJetGetInstanceMiscInfo(inst, unaligned_sig + 1, 29, 0) == JET_errInvalidBufferSize);
    CHECK(!pJetGetInstanceMiscInfo(inst, unaligned_sig + 1, 28, 0));
    JET_SIGNATURE sig;
    memcpy(&sig, unaligned_sig + 1, sizeof(sig));
    char host_name[32] = {0};
    DWORD host_len = sizeof(host_name);
    CHECK(GetComputerNameA(host_name, &host_len));
    host_name[15] = '\0';
    CHECK(sig.ulRandom != 0 && unaligned_sig[0] == 0xAA && unaligned_sig[29] == 0xAA);
    CHECK(!strcmp(sig.szComputerName, host_name));
    CHECK((unsigned char)sig.logtimeCreate.bMonth >= 1 && (unsigned char)sig.logtimeCreate.bMonth <= 12);
    CHECK((unsigned char)sig.logtimeCreate.bDay >= 1 && (unsigned char)sig.logtimeCreate.bDay <= 31);
    CHECK((unsigned char)sig.logtimeCreate.bYear >= 120);

    // 3. Online defragment: preserve input-only passes/secs, no stuck state, re-entrant check.
    unsigned long passes = 3, secs = 7;
    CHECK(!pJetDefragmentA(s, db, "Records", &passes, &secs, 1) && passes == 3 && secs == 7);
    CHECK(!pJetDefragmentA(s, db, NULL, NULL, NULL, 1));
    CHECK(pJetDefragmentA(s, db, NULL, NULL, NULL, 2) == JET_wrnDefragNotRunning);
    CHECK(pJetDefragmentA(s, db, NULL, NULL, NULL, 1 | 0x40) == JET_errFeatureNotAvailable);
    g_defrag_cb = 0;
    g_defrag_reenter_rc = 0;
    CHECK(!pJetDefragment2A(s, db, "Records", NULL, NULL, defrag_cb, 1));
    CHECK(g_defrag_cb == 1 && g_defrag_reenter_rc == JET_wrnDefragAlreadyRunning);
    CHECK(!pJetDefragment3W(s, L"C:\\EseTest\\live.edb", L"Records", NULL, NULL,
                            defrag_cb, &g_defrag_ctx_tag, 1) && g_defrag_cb == 2);

    // 4. OS Snapshot: reject incremental, enforce frozen writes, thaw restores writes.
    JET_OSSNAPID snap = 0;
    CHECK(pJetOSSnapshotPrepare(&snap, 1) == JET_errFeatureNotAvailable);
    // Start a dirty transaction on s2 before freeze; commit must fail while frozen.
    CHECK(!pJetBeginTransaction(s2));
    CHECK(!pJetPrepareUpdate(s2, t_s2, 0));
    uint32_t extra_row = 0x11223344u;
    CHECK(!pJetSetColumn(s2, t_s2, col, &extra_row, 4, 0, NULL));
    CHECK(!pJetUpdate(s2, t_s2, NULL, 0, NULL));

    CHECK(!pJetOSSnapshotPrepare(&snap, 4) && snap != 0);
    CHECK(!pJetOSSnapshotPrepareInstance(snap, inst, 0));
    unsigned long inst_cnt = 0;
    JET_INSTANCE_INFO_A *info_a = NULL;
    CHECK(!pJetOSSnapshotFreezeA(snap, &inst_cnt, &info_a, 0) && inst_cnt == 1 && info_a);
    CHECK(info_a[0].hInstanceId == inst && info_a[0].cDatabases == 1);
    CHECK(!pJetFreeBuffer((char *)info_a));
    // While frozen: reads succeed, mutations and commits fail with JET_errOSSnapshotNotAllowed.
    uint32_t frozen_read = 0;
    CHECK(!pJetRetrieveColumn(s, t, col, &frozen_read, 4, NULL, 0, NULL) && frozen_read == expected_v1);
    CHECK(pJetCommitTransaction(s2, 0) == JET_errOSSnapshotNotAllowed);
    CHECK(pJetPrepareUpdate(s, t, 0) == JET_errOSSnapshotNotAllowed);
    CHECK(pJetDelete(s, t) == JET_errOSSnapshotNotAllowed);
    JET_TABLEID blocked_t = 0;
    CHECK(pJetCreateTableA(s, db, "FrozenTbl", 0, 0, &blocked_t) == JET_errOSSnapshotNotAllowed);

    unsigned long inst_cnt_w = 0;
    JET_INSTANCE_INFO_W *info_w = NULL;
    CHECK(!pJetOSSnapshotGetFreezeInfoW(snap, &inst_cnt_w, &info_w, 0) && inst_cnt_w == 1 && info_w);
    CHECK(!wcscmp(info_w[0].szInstanceName, L"WineEseSrc"));
    CHECK(!pJetFreeBuffer((char *)info_w));
    CHECK(pJetOSSnapshotTruncateLogInstance(snap, inst, 0) == JET_errOSSnapshotInvalidSequence);
    CHECK(!pJetOSSnapshotThaw(snap, 0));
    // After thaw, previously-blocked dirty commit and subsequent delete both succeed.
    CHECK(!pJetCommitTransaction(s2, 0));
    CHECK(!pJetMove(s2, t_s2, INT32_MAX, 0) && !pJetDelete(s2, t_s2));
    CHECK(!pJetCloseTable(s2, t_s2) && !pJetCloseDatabase(s2, db_s2, 0));
    CHECK(!usage(inst, 7, 2, &used) && used == 1);
    CHECK(!pJetOSSnapshotTruncateLogInstance(snap, inst, 0));
    CHECK(!pJetOSSnapshotEnd(snap, 0));
    CHECK(pJetOSSnapshotAbort(snap, 0) == JET_errOSSnapshotInvalidSnapId);

    // 5. Directory backup: reject incremental, preserve prior backup on atomic abort.
    reset_status();
    CHECK(pJetBackupInstanceA(inst, "C:\\EseTest\\bak_dir", 1, status_cb) == JET_errFeatureNotAvailable);
    reset_status();
    CHECK(!pJetBackupInstanceA(inst, "C:\\EseTest\\bak_dir", 0, status_cb));
    CHECK(g_last_snp == JET_snpBackup && g_status_begin == 1 && g_status_progress >= 1 && g_status_complete == 1);
    CHECK(pJetBackupInstanceA(inst, "C:\\EseTest\\bak_dir", 0, NULL) == JET_errBackupDirectoryNotEmpty);

    // Mutate live DB to V2, then abort an atomic backup mid-flight; prior V1 backup must remain intact.
    uint32_t expected_v2 = 0xCAFE55AAu;
    CHECK(!pJetBeginTransaction(s));
    CHECK(!pJetMove(s, t, INT32_MIN, 0));
    CHECK(!pJetPrepareUpdate(s, t, 2));
    CHECK(!pJetSetColumn(s, t, col, &expected_v2, 4, 0, NULL));
    CHECK(!pJetUpdate(s, t, NULL, 0, NULL));
    CHECK(!pJetCommitTransaction(s, 0));

    reset_status();
    g_abort_inst = inst;
    CHECK(pJetBackupInstanceA(inst, "C:\\EseTest\\bak_dir", 4, abort_backup_cb) == -801);
    CHECK(g_status_progress >= 1 && g_status_fail == 1);
    g_abort_inst = JET_instanceNil;

    // Verify bak_dir still restores V1 cleanly despite the aborted atomic backup!
    {
        JET_INSTANCE inst_v1 = JET_instanceNil;
        JET_SESID sv1 = JET_sesidNil;
        JET_DBID dbv1 = 0;
        JET_TABLEID tv1 = 0;
        CHECK(!pJetCreateInstanceA(&inst_v1, "WineEseAtomicCheck"));
        CHECK(!pJetRestoreInstanceA(inst_v1, "C:\\EseTest\\bak_dir", "C:\\EseTest\\rest_v1", NULL));
        CHECK(!pJetInit(&inst_v1) && !pJetBeginSessionA(inst_v1, &sv1, NULL, NULL));
        CHECK(!pJetAttachDatabaseA(sv1, "C:\\EseTest\\rest_v1\\live.edb", 0));
        CHECK(!pJetOpenDatabaseA(sv1, "C:\\EseTest\\rest_v1\\live.edb", NULL, &dbv1, 0));
        CHECK(!pJetOpenTableA(sv1, dbv1, "Records", NULL, 0, 0, &tv1));
        CHECK(!pJetMove(sv1, tv1, INT32_MIN, 0));
        uint32_t got_v1 = 0;
        unsigned long act_v1 = 0;
        CHECK(!pJetRetrieveColumn(sv1, tv1, col, &got_v1, 4, &act_v1, 0, NULL));
        CHECK(act_v1 == 4 && got_v1 == expected_v1);
        CHECK(!pJetCloseTable(sv1, tv1) && !pJetCloseDatabase(sv1, dbv1, 0));
        CHECK(!pJetEndSession(sv1, 0) && !pJetTerm(inst_v1));
    }

    // Completed atomic backup swaps bak_dir to V2.
    CHECK(!pJetBackupInstanceW(inst, L"C:\\EseTest\\bak_dir", 4, NULL));
    CHECK(!pJetStopBackupInstance(inst));
    CHECK(pJetRestoreInstanceA(inst, "C:\\EseTest\\bak_dir", "C:\\EseTest\\rest1", NULL) == JET_errAlreadyInitialized);

    // 6. Streaming external backup -> Win32 WriteFile -> JetExternalRestore2W (10 args).
    CHECK(pJetBeginExternalBackupInstance(inst, 4) == -900);
    CHECK(pJetBeginExternalBackupInstance(inst, 1) == JET_errFeatureNotAvailable);
    CHECK(!pJetBeginExternalBackupInstance(inst, 0));
    CHECK(pJetBeginExternalBackupInstance(inst, 0) == JET_errBackupInProgress);
    unsigned long szz_bytes = 0;
    CHECK(!pJetGetAttachInfoInstanceA(inst, NULL, 0, &szz_bytes) && szz_bytes > 8);
    // Truncated szz output must be double-NUL terminated.
    char trunc_buf[10];
    memset(trunc_buf, 0x77, sizeof(trunc_buf));
    unsigned long trunc_act = 0;
    CHECK(!pJetGetAttachInfoInstanceA(inst, trunc_buf + 1, 8, &trunc_act));
    CHECK(trunc_act == szz_bytes && trunc_buf[0] == 0x77 && trunc_buf[7] == 0 && trunc_buf[8] == 0 && trunc_buf[9] == 0x77);

    char attach_buf[260];
    CHECK(szz_bytes < sizeof(attach_buf));
    CHECK(!pJetGetAttachInfoInstanceA(inst, attach_buf + 1, szz_bytes, &szz_bytes));
    CHECK(!_stricmp(attach_buf + 1, "C:\\EseTest\\live.edb"));

    JET_HANDLE hf = 0;
    unsigned long fsz_lo = 0, fsz_hi = 0;
    CHECK(!pJetOpenFileInstanceA(inst, attach_buf + 1, &hf, &fsz_lo, &fsz_hi));
    CHECK(hf != 0 && fsz_lo >= 4096 && fsz_hi == 0);
    typedef LONG (WINAPI *open_section)(JET_INSTANCE, const void *, JET_HANDLE *,
                                        LONG, LONG, ULONGLONG, ULONG *, LONG *);
    const char *exports[] = {"JetOpenFileSectionInstance", "JetOpenFileSectionInstanceA",
                             "JetOpenFileSectionInstanceW"};
    for (int i = 0; i < 3; ++i) {
        open_section open = (open_section)(void *)GetProcAddress(dll, exports[i]);
        const void *path = i == 2 ? (const void *)L"C:\\EseTest\\live.edb" : (const void *)(attach_buf + 1);
        JET_HANDLE section = 0;
        ULONG low = 0, got = 0;
        LONG high = -1;
        char magic[4];
        CHECK(open);
        CHECK(open(inst, path, &section, 0, 2, 0, &low, &high) == -1);
        CHECK(open(inst, path, &section, 0, 1, 1ULL << 32, &low, &high) == JET_errInvalidParameter);
        CHECK(!section && !low && high == -1);
        CHECK(!open(inst, path, &section, 0, 1, 0, &low, &high));
        CHECK(section && section != hf && low == fsz_lo && high == 0);
        CHECK(!pJetReadFileInstance(inst, section, magic, sizeof(magic), &got));
        CHECK(got == 4 && !memcmp(magic, "ESE0", 4));
        CHECK(!pJetCloseFileInstance(inst, section));
    }
    HANDLE h_out = CreateFileA("C:\\EseTest\\ext_copy.edb", GENERIC_WRITE, 0, NULL,
                               CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h_out != INVALID_HANDLE_VALUE);
    unsigned char chunk[1024];
    unsigned long total_read = 0;
    for (;;) {
        unsigned long got = 0;
        CHECK(!pJetReadFileInstance(inst, hf, chunk, sizeof(chunk), &got));
        if (got == 0) break;
        DWORD written = 0;
        CHECK(WriteFile(h_out, chunk, got, &written, NULL) && written == got);
        total_read += got;
    }
    CloseHandle(h_out);
    CHECK(total_read == fsz_lo);
    CHECK(!pJetCloseFileInstance(inst, hf));

    unsigned char log_raw[24];
    unsigned long log_bytes = 0;
    CHECK(!pJetGetLogInfoInstance2W(inst, NULL, 0, &log_bytes, (JET_LOGINFO_W *)(log_raw + 1)));
    JET_LOGINFO_W log_info;
    memcpy(&log_info, log_raw + 1, sizeof(log_info));
    CHECK(log_info.cbSize == sizeof(JET_LOGINFO_W) && log_info.ulGenLow == 0 && log_info.ulGenHigh == 0);
    unsigned long trunc_bytes = 0;
    CHECK(!pJetGetTruncateLogInfoInstanceA(inst, NULL, 0, &trunc_bytes) && trunc_bytes == 2);
    CHECK(!pJetTruncateLogInstance(inst));
    CHECK(!pJetEndExternalBackupInstance2(inst, 1));

    // 7. Offline JetCompact rejects repair flag, succeeds with stats flag.
    CHECK(!pJetCloseTable(s, t) && !pJetCloseDatabase(s, db, 0));
    CHECK(pJetCompactA(s, "C:\\EseTest\\live.edb", "C:\\EseTest\\repair.edb", NULL, NULL, 0x40)
          == JET_errFeatureNotAvailable);
    reset_status();
    CHECK(!pJetCompactA(s, "C:\\EseTest\\live.edb", "C:\\EseTest\\compact.edb", status_cb, NULL, 0x20));
    CHECK(g_last_snp == JET_snpCompact && g_status_begin == 1 && g_status_complete == 1);
    CHECK(GetFileAttributesA("C:\\EseTest\\DFRGINFO.TXT") != INVALID_FILE_ATTRIBUTES);

    CHECK(!pJetEndSession(s2, 0) && !pJetEndSession(s, 0) && !pJetTerm(inst));

    // 8. Directory restore into a brand-new instance & verify V2 row data.
    JET_INSTANCE inst_r = JET_instanceNil;
    JET_SESID sr = JET_sesidNil;
    JET_DBID dbr = 0;
    JET_TABLEID tr = 0;
    reset_status();
    CHECK(!pJetCreateInstanceA(&inst_r, "WineEseRest"));
    CHECK(!pJetRestoreInstanceW(inst_r, L"C:\\EseTest\\bak_dir", L"C:\\EseTest\\rest_out", status_cb));
    CHECK(g_last_snp == JET_snpRestore && g_status_begin == 1 && g_status_complete == 1);
    CHECK(!pJetInit(&inst_r) && !pJetBeginSessionA(inst_r, &sr, NULL, NULL));
    CHECK(!pJetAttachDatabaseA(sr, "C:\\EseTest\\rest_out\\live.edb", 0));
    CHECK(!pJetOpenDatabaseA(sr, "C:\\EseTest\\rest_out\\live.edb", NULL, &dbr, 0));
    CHECK(!pJetOpenTableA(sr, dbr, "Records", NULL, 0, 0, &tr));
    CHECK(!pJetMove(sr, tr, INT32_MIN, 0));
    uint32_t read_back = 0;
    unsigned long cb_act = 0;
    CHECK(!pJetRetrieveColumn(sr, tr, col, &read_back, 4, &cb_act, 0, NULL));
    CHECK(cb_act == 4 && read_back == expected_v2);
    CHECK(!pJetCloseTable(sr, tr) && !pJetCloseDatabase(sr, dbr, 0));
    CHECK(!pJetEndSession(sr, 0) && !pJetTerm(inst_r));

    // 9. External restore (10-arg JetExternalRestore2W) rejects log replay and restores V2.
    JET_INSTANCE inst_e = JET_instanceNil;
    JET_SESID se = JET_sesidNil;
    JET_DBID dbe = 0;
    JET_TABLEID te = 0;
    WCHAR old_path[] = L"C:\\EseTest\\live.edb";
    WCHAR new_path[] = L"C:\\EseTest\\ext_copy.edb";
    JET_RSTMAP_W rst = { old_path, new_path };
    CHECK(!pJetCreateInstanceA(&inst_e, "WineEseExt"));
    CHECK(pJetExternalRestore2W(NULL, L"C:\\EseTest\\logs", &rst, 1, NULL, &log_info,
                                L"WineEseExt", NULL, NULL, NULL) == JET_errFeatureNotAvailable);
    JET_LOGINFO_W bad_log = log_info;
    bad_log.ulGenLow = 1;
    bad_log.ulGenHigh = 2;
    CHECK(pJetExternalRestore2W(NULL, NULL, &rst, 1, NULL, &bad_log,
                                L"WineEseExt", NULL, NULL, NULL) == JET_errFeatureNotAvailable);
    reset_status();
    CHECK(!pJetExternalRestore2W(NULL, NULL, &rst, 1, NULL, &log_info,
                                 L"WineEseExt", NULL, NULL, status_cb));
    CHECK(g_last_snp == JET_snpRestore && g_status_begin == 1 && g_status_complete == 1);
    CHECK(!pJetInit(&inst_e) && !pJetBeginSessionA(inst_e, &se, NULL, NULL));
    CHECK(pJetExternalRestore2W(NULL, NULL, &rst, 1, NULL, &log_info,
                                L"WineEseExt", NULL, NULL, NULL) == JET_errAlreadyInitialized);
    CHECK(!pJetAttachDatabaseW(se, new_path, 0));
    CHECK(!pJetOpenDatabaseW(se, new_path, NULL, &dbe, 0));
    CHECK(!pJetOpenTableA(se, dbe, "Records", NULL, 0, 0, &te));
    CHECK(!pJetMove(se, te, INT32_MIN, 0));
    read_back = 0;
    CHECK(!pJetRetrieveColumn(se, te, col, &read_back, 4, &cb_act, 0, NULL));
    CHECK(cb_act == 4 && read_back == expected_v2);
    CHECK(!pJetCloseTable(se, te) && !pJetCloseDatabase(se, dbe, 0));
    CHECK(!pJetEndSession(se, 0) && !pJetTerm(inst_e));

    puts("PASS database");
    return 0;
}
