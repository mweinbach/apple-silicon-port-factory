// Dynamic Win64 guest test for verified esent.dll wave-53 provider:
//   JetConfigureProcessForCrashDump (ordinal #47, RVA 0x1acf70)
// Exercises invalid grbit rejection, pre-init and live-instance crash-dump
// configuration across documented cache-dump flags, odd-aligned ESE output
// buffers with sentinel guard bytes, data integrity across crash-dump calls,
// and optional guest-local WER memory-block cross-checking.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define GET_API(lib, sig, name) \
    sig p##name = (sig)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

typedef LONG LOCAL_JET_ERR;
typedef ULONG_PTR LOCAL_JET_INSTANCE;
typedef ULONG_PTR LOCAL_JET_SESID;
typedef ULONG LOCAL_JET_DBID;
typedef ULONG_PTR LOCAL_JET_TABLEID;
typedef ULONG LOCAL_JET_COLUMNID;
typedef ULONG LOCAL_JET_GRBIT;

#define LOCAL_JET_errSuccess 0
#define LOCAL_JET_errInvalidGrbit (-900)
#define LOCAL_JET_coltypLong 4u
#define LOCAL_JET_bitColumnFixed 0x00000001u
#define LOCAL_JET_prepInsert 0u
#define LOCAL_JET_MoveFirst ((LONG)0x80000000u)

#define LOCAL_JET_bitConfigDumpMinimum 0x00000001u
#define LOCAL_JET_bitConfigDumpMaximum 0x00000002u
#define LOCAL_JET_bitConfigDumpCacheMinimum 0x00000004u
#define LOCAL_JET_bitConfigDumpCacheMaximum 0x00000008u
#define LOCAL_JET_bitConfigDumpCacheIncludeDirtyPages 0x00000010u
#define LOCAL_JET_bitConfigDumpCacheIncludeCachedPages 0x00000020u
#define LOCAL_JET_bitConfigDumpCacheIncludeCorruptedPages 0x00000040u
#define LOCAL_JET_bitConfigDumpCacheIncludeActivePages 0x00000080u
#define LOCAL_JET_bitConfigDumpForce 0x80000000u

#define LOCAL_HR_ERROR_NOT_FOUND ((HRESULT)0x80070490u)

typedef struct _LOCAL_JET_COLUMNDEF {
    ULONG cbStruct;
    LOCAL_JET_COLUMNID columnid;
    ULONG coltyp;
    USHORT wCountry;
    USHORT langid;
    USHORT cp;
    USHORT wCollate;
    ULONG cbMax;
    LOCAL_JET_GRBIT grbit;
} LOCAL_JET_COLUMNDEF;
_Static_assert(sizeof(LOCAL_JET_COLUMNDEF) == 28, "JET_COLUMNDEF size");

typedef LOCAL_JET_ERR (WINAPI *PFN_JetConfigureProcessForCrashDump)(LOCAL_JET_GRBIT);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetCreateInstanceA)(LOCAL_JET_INSTANCE *, const char *);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetInit)(LOCAL_JET_INSTANCE *);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetTerm)(LOCAL_JET_INSTANCE);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetBeginSessionA)(
    LOCAL_JET_INSTANCE, LOCAL_JET_SESID *, const char *, const char *);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetEndSession)(LOCAL_JET_SESID, LOCAL_JET_GRBIT);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetCreateDatabaseA)(
    LOCAL_JET_SESID, const char *, const char *, LOCAL_JET_DBID *, LOCAL_JET_GRBIT);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetCloseDatabase)(
    LOCAL_JET_SESID, LOCAL_JET_DBID, LOCAL_JET_GRBIT);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetCreateTableA)(
    LOCAL_JET_SESID, LOCAL_JET_DBID, const char *, ULONG, ULONG, LOCAL_JET_TABLEID *);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetCloseTable)(LOCAL_JET_SESID, LOCAL_JET_TABLEID);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetAddColumnA)(
    LOCAL_JET_SESID, LOCAL_JET_TABLEID, const char *, const LOCAL_JET_COLUMNDEF *,
    const void *, ULONG, LOCAL_JET_COLUMNID *);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetBeginTransaction)(LOCAL_JET_SESID);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetCommitTransaction)(LOCAL_JET_SESID, LOCAL_JET_GRBIT);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetRollback)(LOCAL_JET_SESID, LOCAL_JET_GRBIT);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetPrepareUpdate)(
    LOCAL_JET_SESID, LOCAL_JET_TABLEID, ULONG);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetSetColumn)(
    LOCAL_JET_SESID, LOCAL_JET_TABLEID, LOCAL_JET_COLUMNID, const void *, ULONG,
    LOCAL_JET_GRBIT, const void *);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetUpdate)(
    LOCAL_JET_SESID, LOCAL_JET_TABLEID, void *, ULONG, ULONG *);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetMove)(
    LOCAL_JET_SESID, LOCAL_JET_TABLEID, LONG, LOCAL_JET_GRBIT);
typedef LOCAL_JET_ERR (WINAPI *PFN_JetRetrieveColumn)(
    LOCAL_JET_SESID, LOCAL_JET_TABLEID, LOCAL_JET_COLUMNID, void *, ULONG,
    ULONG *, LOCAL_JET_GRBIT, void *);

typedef HRESULT (WINAPI *PFN_WerReportCreate)(LPCWSTR, DWORD, const void *, HANDLE *);
typedef HRESULT (WINAPI *PFN_WerReportCloseHandle)(HANDLE);
typedef HRESULT (WINAPI *PFN_WerpAddRegisteredDataToReport)(HANDLE, HANDLE);

static ULONG rd_u32_le(const unsigned char *p) {
    return (ULONG)p[0]
        | ((ULONG)p[1] << 8)
        | ((ULONG)p[2] << 16)
        | ((ULONG)p[3] << 24);
}

static ULONG_PTR rd_uptr_le(const unsigned char *p) {
    ULONG_PTR v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static HRESULT probe_wer_registered_data(
    PFN_WerReportCreate pCreate,
    PFN_WerReportCloseHandle pClose,
    PFN_WerpAddRegisteredDataToReport pAddReg) {
    HANDLE hrep = NULL;
    HRESULT hr = pCreate(L"Ese53CrashDumpProbe", 2u, NULL, &hrep);
    if (hr != S_OK || hrep == NULL) {
        return E_FAIL;
    }
    hr = pAddReg(hrep, GetCurrentProcess());
    (void)pClose(hrep);
    return hr;
}

int main(void) {
    HMODULE dll = LoadLibraryA("esent.dll");
    CHECK(dll != NULL);

    GET_API(dll, PFN_JetConfigureProcessForCrashDump, JetConfigureProcessForCrashDump);
    GET_API(dll, PFN_JetCreateInstanceA, JetCreateInstanceA);
    GET_API(dll, PFN_JetInit, JetInit);
    GET_API(dll, PFN_JetTerm, JetTerm);
    GET_API(dll, PFN_JetBeginSessionA, JetBeginSessionA);
    GET_API(dll, PFN_JetEndSession, JetEndSession);
    GET_API(dll, PFN_JetCreateDatabaseA, JetCreateDatabaseA);
    GET_API(dll, PFN_JetCloseDatabase, JetCloseDatabase);
    GET_API(dll, PFN_JetCreateTableA, JetCreateTableA);
    GET_API(dll, PFN_JetCloseTable, JetCloseTable);
    GET_API(dll, PFN_JetAddColumnA, JetAddColumnA);
    GET_API(dll, PFN_JetBeginTransaction, JetBeginTransaction);
    GET_API(dll, PFN_JetCommitTransaction, JetCommitTransaction);
    GET_API(dll, PFN_JetRollback, JetRollback);
    GET_API(dll, PFN_JetPrepareUpdate, JetPrepareUpdate);
    GET_API(dll, PFN_JetSetColumn, JetSetColumn);
    GET_API(dll, PFN_JetUpdate, JetUpdate);
    GET_API(dll, PFN_JetMove, JetMove);
    GET_API(dll, PFN_JetRetrieveColumn, JetRetrieveColumn);

    // Optional cross-DLL WER probe when WerpAddRegisteredDataToReport is exported.
    HMODULE wer = LoadLibraryA("wer.dll");
    PFN_WerReportCreate pWerCreate = NULL;
    PFN_WerReportCloseHandle pWerClose = NULL;
    PFN_WerpAddRegisteredDataToReport pWerAddReg = NULL;
    if (wer != NULL) {
        pWerCreate = (PFN_WerReportCreate)(void *)GetProcAddress(wer, "WerReportCreate");
        pWerClose = (PFN_WerReportCloseHandle)(void *)GetProcAddress(wer, "WerReportCloseHandle");
        pWerAddReg = (PFN_WerpAddRegisteredDataToReport)(void *)GetProcAddress(
            wer, "WerpAddRegisteredDataToReport");
    }
    int have_wer_probe = (pWerCreate != NULL && pWerClose != NULL && pWerAddReg != NULL);

    // 1. Negative grbit validation: zero and any bit in 0x7FFFFF00 rejected.
    static const LOCAL_JET_GRBIT bad_grbits[] = {
        0u,
        0x00000100u,
        0x00001000u,
        0x00010000u,
        0x40000000u,
        0x7FFFFF00u,
        0x7FFFFFFFu,
        0x80000100u,
    };
    for (size_t i = 0; i < sizeof(bad_grbits) / sizeof(bad_grbits[0]); ++i) {
        CHECK(pJetConfigureProcessForCrashDump(bad_grbits[i]) == LOCAL_JET_errInvalidGrbit);
    }

    // 2. Positive pre-init checks across every documented valid flag.
    static const LOCAL_JET_GRBIT valid_grbits[] = {
        LOCAL_JET_bitConfigDumpMinimum,
        LOCAL_JET_bitConfigDumpMaximum,
        LOCAL_JET_bitConfigDumpCacheMinimum,
        LOCAL_JET_bitConfigDumpCacheMaximum,
        LOCAL_JET_bitConfigDumpCacheIncludeDirtyPages,
        LOCAL_JET_bitConfigDumpCacheIncludeCachedPages,
        LOCAL_JET_bitConfigDumpCacheIncludeCorruptedPages,
        LOCAL_JET_bitConfigDumpCacheIncludeActivePages,
        LOCAL_JET_bitConfigDumpForce,
        LOCAL_JET_bitConfigDumpMinimum | LOCAL_JET_bitConfigDumpCacheIncludeDirtyPages,
        LOCAL_JET_bitConfigDumpMaximum | LOCAL_JET_bitConfigDumpForce,
    };
    for (size_t i = 0; i < sizeof(valid_grbits) / sizeof(valid_grbits[0]); ++i) {
        CHECK(pJetConfigureProcessForCrashDump(valid_grbits[i]) == LOCAL_JET_errSuccess);
    }
    if (have_wer_probe) {
        CHECK(probe_wer_registered_data(pWerCreate, pWerClose, pWerAddReg) ==
              LOCAL_HR_ERROR_NOT_FOUND);
    }

    // 3. Bring up a live ESE instance/session/database/table with odd-aligned out buffers.
    unsigned char inst_buf[16];
    memset(inst_buf, 0xA5, sizeof(inst_buf));
    CHECK(pJetCreateInstanceA((LOCAL_JET_INSTANCE *)(inst_buf + 1), "ZeroEse53Inst") ==
          LOCAL_JET_errSuccess);
    CHECK(inst_buf[0] == 0xA5 && inst_buf[1 + sizeof(LOCAL_JET_INSTANCE)] == 0xA5);
    CHECK(pJetInit((LOCAL_JET_INSTANCE *)(inst_buf + 1)) == LOCAL_JET_errSuccess);
    LOCAL_JET_INSTANCE inst = rd_uptr_le(inst_buf + 1);
    CHECK(inst != 0 && inst != (LOCAL_JET_INSTANCE)-1);

    unsigned char sid_buf[16];
    memset(sid_buf, 0x5A, sizeof(sid_buf));
    CHECK(pJetBeginSessionA(inst, (LOCAL_JET_SESID *)(sid_buf + 1), NULL, NULL) ==
          LOCAL_JET_errSuccess);
    CHECK(sid_buf[0] == 0x5A && sid_buf[1 + sizeof(LOCAL_JET_SESID)] == 0x5A);
    LOCAL_JET_SESID sid = rd_uptr_le(sid_buf + 1);

    unsigned char db_buf[12];
    memset(db_buf, 0xC3, sizeof(db_buf));
    CHECK(pJetCreateDatabaseA(
              sid, "C:\\Temp\\zero_ese53.edb", NULL, (LOCAL_JET_DBID *)(db_buf + 1), 0) ==
          LOCAL_JET_errSuccess);
    CHECK(db_buf[0] == 0xC3 && db_buf[5] == 0xC3);
    LOCAL_JET_DBID dbid = rd_u32_le(db_buf + 1);

    unsigned char tid_buf[16];
    memset(tid_buf, 0x3C, sizeof(tid_buf));
    CHECK(pJetCreateTableA(sid, dbid, "DumpRows", 16, 80, (LOCAL_JET_TABLEID *)(tid_buf + 1)) ==
          LOCAL_JET_errSuccess);
    CHECK(tid_buf[0] == 0x3C && tid_buf[1 + sizeof(LOCAL_JET_TABLEID)] == 0x3C);
    LOCAL_JET_TABLEID tid = rd_uptr_le(tid_buf + 1);

    LOCAL_JET_COLUMNDEF coldef;
    memset(&coldef, 0, sizeof(coldef));
    coldef.cbStruct = sizeof(coldef);
    coldef.coltyp = LOCAL_JET_coltypLong;
    coldef.cbMax = 4;
    coldef.grbit = LOCAL_JET_bitColumnFixed;

    unsigned char cid_buf[12];
    memset(cid_buf, 0x96, sizeof(cid_buf));
    CHECK(pJetAddColumnA(
              sid, tid, "Val", &coldef, NULL, 0, (LOCAL_JET_COLUMNID *)(cid_buf + 1)) ==
          LOCAL_JET_errSuccess);
    CHECK(cid_buf[0] == 0x96 && cid_buf[5] == 0x96);
    LOCAL_JET_COLUMNID cid = rd_u32_le(cid_buf + 1);
    CHECK(cid != 0);

    // Insert committed row.
    CHECK(pJetBeginTransaction(sid) == LOCAL_JET_errSuccess);
    CHECK(pJetPrepareUpdate(sid, tid, LOCAL_JET_prepInsert) == LOCAL_JET_errSuccess);
    const ULONG committed_val = 0x53E5E001u;
    CHECK(pJetSetColumn(sid, tid, cid, &committed_val, 4, 0, NULL) == LOCAL_JET_errSuccess);
    CHECK(pJetUpdate(sid, tid, NULL, 0, NULL) == LOCAL_JET_errSuccess);
    CHECK(pJetCommitTransaction(sid, 0) == LOCAL_JET_errSuccess);

    // Open a dirty uncommitted transaction so dirty-page cache inclusion is active.
    CHECK(pJetBeginTransaction(sid) == LOCAL_JET_errSuccess);
    CHECK(pJetPrepareUpdate(sid, tid, LOCAL_JET_prepInsert) == LOCAL_JET_errSuccess);
    const ULONG dirty_val = 0x53E5E002u;
    CHECK(pJetSetColumn(sid, tid, cid, &dirty_val, 4, 0, NULL) == LOCAL_JET_errSuccess);
    CHECK(pJetUpdate(sid, tid, NULL, 0, NULL) == LOCAL_JET_errSuccess);

    // 4. Positive crash-dump configuration on live ESE state.
    CHECK(pJetConfigureProcessForCrashDump(
              LOCAL_JET_bitConfigDumpMinimum |
              LOCAL_JET_bitConfigDumpCacheIncludeDirtyPages) == LOCAL_JET_errSuccess);
    if (have_wer_probe) {
        CHECK(probe_wer_registered_data(pWerCreate, pWerClose, pWerAddReg) == S_OK);
    }

    CHECK(pJetConfigureProcessForCrashDump(
              LOCAL_JET_bitConfigDumpMinimum | LOCAL_JET_bitConfigDumpMaximum) ==
          LOCAL_JET_errSuccess);
    CHECK(pJetConfigureProcessForCrashDump(
              LOCAL_JET_bitConfigDumpForce | LOCAL_JET_bitConfigDumpCacheMaximum) ==
          LOCAL_JET_errSuccess);
    // Invalid grbit mid-session still rejected cleanly.
    CHECK(pJetConfigureProcessForCrashDump(0x00000400u) == LOCAL_JET_errInvalidGrbit);

    // Roll back dirty transaction and verify committed row survived untouched.
    CHECK(pJetRollback(sid, 0) == LOCAL_JET_errSuccess);
    CHECK(pJetConfigureProcessForCrashDump(LOCAL_JET_bitConfigDumpCacheIncludeDirtyPages) ==
          LOCAL_JET_errSuccess);

    CHECK(pJetMove(sid, tid, LOCAL_JET_MoveFirst, 0) == LOCAL_JET_errSuccess);
    unsigned char out_raw[12];
    unsigned char actual_raw[12];
    memset(out_raw, 0xEE, sizeof(out_raw));
    memset(actual_raw, 0x77, sizeof(actual_raw));
    CHECK(pJetRetrieveColumn(
              sid, tid, cid, out_raw + 1, 4, (ULONG *)(actual_raw + 1), 0, NULL) ==
          LOCAL_JET_errSuccess);
    CHECK(out_raw[0] == 0xEE && out_raw[5] == 0xEE);
    CHECK(actual_raw[0] == 0x77 && actual_raw[5] == 0x77);
    CHECK(rd_u32_le(actual_raw + 1) == 4u);
    CHECK(rd_u32_le(out_raw + 1) == committed_val);

    // 5. Tear down ESE instance and clear crash-dump registration.
    CHECK(pJetCloseTable(sid, tid) == LOCAL_JET_errSuccess);
    CHECK(pJetCloseDatabase(sid, dbid, 0) == LOCAL_JET_errSuccess);
    CHECK(pJetEndSession(sid, 0) == LOCAL_JET_errSuccess);
    CHECK(pJetTerm(inst) == LOCAL_JET_errSuccess);

    CHECK(pJetConfigureProcessForCrashDump(LOCAL_JET_bitConfigDumpMaximum) ==
          LOCAL_JET_errSuccess);
    if (have_wer_probe) {
        CHECK(probe_wer_registered_data(pWerCreate, pWerClose, pWerAddReg) ==
              LOCAL_HR_ERROR_NOT_FOUND);
    }

    puts("PASS zero_ese53");
    return 0;
}
