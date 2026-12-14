// Win64 guest test covering the 28 new esent.dll providers with positive and
// negative checks via LoadLibraryA / GetProcAddress.
#undef _WIN32_WINNT
#include "check.h"
#include <esent.h>

#ifndef JET_bitColumnFixed
#define JET_bitColumnFixed 0x00000001
#endif
#ifndef JET_prepInsert
#define JET_prepInsert 0
#endif

#define GET_API(name, sig) \
    sig p##name = (sig)(void *)GetProcAddress(dll, #name); \
    CHECK(p##name != NULL)

#define GET_SDK_API(fn) \
    __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(dll, #fn); \
    CHECK(p##fn != NULL)

typedef HRESULT (WINAPI *PFN_DebugExtensionInitialize)(ULONG *, ULONG *);
typedef JET_ERR (JET_API *PFN_JetTracing)(ULONG, ULONG, JET_API_PTR);
typedef JET_ERR (JET_API *PFN_JetConvertDDL)(JET_SESID, JET_DBID, ULONG, void *, ULONG);
typedef JET_ERR (JET_API *PFN_JetBeginSurrogateBackup)(JET_INSTANCE, ULONG, ULONG, JET_GRBIT);
typedef JET_ERR (JET_API *PFN_JetEndSurrogateBackup)(JET_INSTANCE, JET_GRBIT);
typedef JET_ERR (JET_API *PFN_JetDatabaseScan)(
    JET_SESID, JET_DBID, ULONG *, ULONG, JET_CALLBACK, JET_GRBIT);
typedef JET_ERR (JET_API *PFN_JetGetPageInfo)(
    void *, ULONG, void *, ULONG, JET_GRBIT, ULONG);
typedef JET_ERR (JET_API *PFN_JetGetLogFileInfoA)(const char *, void *, ULONG, ULONG);
typedef JET_ERR (JET_API *PFN_JetGetLogFileInfoW)(const WCHAR *, void *, ULONG, ULONG);
typedef JET_ERR (JET_API *PFN_JetRemoveLogfileA)(const char *, const char *, JET_GRBIT);
typedef JET_ERR (JET_API *PFN_JetRemoveLogfileW)(const WCHAR *, const WCHAR *, JET_GRBIT);
typedef JET_ERR (JET_API *PFN_JetGetDatabasePages)(
    JET_SESID, JET_DBID, ULONG, ULONG, void *, ULONG, ULONG *, JET_GRBIT);
typedef JET_ERR (JET_API *PFN_JetBeginIncReseedA)(JET_INSTANCE, const char *, ULONG, JET_GRBIT);
typedef JET_ERR (JET_API *PFN_JetBeginIncReseedW)(JET_INSTANCE, const WCHAR *, ULONG, JET_GRBIT);
typedef JET_ERR (JET_API *PFN_JetPatchPagesA)(
    JET_INSTANCE, const char *, ULONG, ULONG, const void *, ULONG, JET_GRBIT);
typedef JET_ERR (JET_API *PFN_JetPatchPagesW)(
    JET_INSTANCE, const WCHAR *, ULONG, ULONG, const void *, ULONG, JET_GRBIT);
typedef JET_ERR (JET_API *PFN_JetEndIncReseedA)(
    JET_INSTANCE, const char *, ULONG, ULONG, ULONG, JET_GRBIT);
typedef JET_ERR (JET_API *PFN_JetEndIncReseedW)(
    JET_INSTANCE, const WCHAR *, ULONG, ULONG, ULONG, JET_GRBIT);
typedef JET_ERR (JET_API *PFN_JetDBUtilities)(void *);

typedef struct _LOCAL_DDLCHANGECOLUMN_A {
    const char *szTable;
    const char *szColumn;
    ULONG coltypNew;
    JET_GRBIT grbitNew;
} LOCAL_DDLCHANGECOLUMN_A;

typedef struct _LOCAL_DDLCHANGECOLUMN_W {
    const WCHAR *szTable;
    const WCHAR *szColumn;
    ULONG coltypNew;
    JET_GRBIT grbitNew;
} LOCAL_DDLCHANGECOLUMN_W;

typedef struct _LOCAL_DDLMAXCOLUMNSIZE_A {
    const char *szTable;
    const char *szColumn;
    ULONG cbMax;
} LOCAL_DDLMAXCOLUMNSIZE_A;

typedef struct _LOCAL_DDLINDEXDENSITY_W {
    const WCHAR *szTable;
    const WCHAR *szIndex;
    ULONG ulDensity;
} LOCAL_DDLINDEXDENSITY_W;

typedef struct _LOCAL_PAGEINFO {
    ULONG pgno;
    ULONG flagsBits;
    ULONGLONG checksumActual;
    ULONGLONG checksumExpected;
    ULONGLONG dbtime;
    ULONGLONG structureChecksum;
    ULONGLONG flags;
} LOCAL_PAGEINFO;

typedef struct _LOCAL_PAGEINFO2 {
    LOCAL_PAGEINFO pageInfo;
    ULONGLONG rgChecksumActual[3];
    ULONGLONG rgChecksumExpected[3];
} LOCAL_PAGEINFO2;

typedef struct _LOCAL_LOGINFOMISC {
    ULONG ulGeneration;
    JET_SIGNATURE signLog;
    JET_LOGTIME logtimeCreate;
    JET_LOGTIME logtimePreviousGeneration;
    ULONG ulFlags;
    ULONG ulVersionMajor;
    ULONG ulVersionMinor;
    ULONG ulVersionUpdate;
    ULONG cbSectorSize;
    ULONG cbHeader;
    ULONG cbFile;
    ULONG cbDatabasePageSize;
} LOCAL_LOGINFOMISC;

typedef struct _LOCAL_LOGINFOMISC2 {
    LOCAL_LOGINFOMISC base;
    JET_LGPOS lgposCheckpoint;
} LOCAL_LOGINFOMISC2;

typedef struct _LOCAL_LOGINFOMISC3 {
    ULONG ulGeneration;
    JET_SIGNATURE signLog;
    JET_LOGTIME logtimeCreate;
    JET_LOGTIME logtimePreviousGeneration;
    ULONG ulFlags;
    ULONG ulVersionMajor;
    ULONG ulVersionUpdateMajor;
    ULONG ulVersionUpdateMinor;
    ULONG cbSectorSize;
    ULONG cbHeader;
    ULONG cbFile;
    ULONG cbDatabasePageSize;
    JET_LGPOS lgposCheckpoint;
    ULONG ulVersionMinorDeprecated;
    ULONGLONG checksumPrevLogAllSegments;
} LOCAL_LOGINFOMISC3;

typedef struct _LOCAL_DBUTIL_A {
    ULONG cbStruct;
    JET_SESID sesid;
    JET_DBID dbid;
    JET_TABLEID tableid;
    ULONG op;
    ULONG edbdump;
    JET_GRBIT grbitOptions;
    union {
        struct {
            const char *szDatabase;
            const char *szSLV;
            const char *szBackup;
            const char *szTable;
            const char *szIndex;
            const char *szIntegPrefix;
            LONG pgno;
            LONG iline;
            LONG lGeneration;
            LONG isec;
            LONG ib;
            LONG cRetry;
            void *pfnCallback;
            void *pvCallback;
        };
        struct {
            const char *szLog;
            const char *szBase;
            void *pvBuffer;
            LONG cbBuffer;
        } checksumlogfrommemory;
        struct {
            const char *szDatabase;
            ULONG pgnoFirst;
            ULONG pgnoLast;
            void *pfnSpaceCatCallback;
            void *pvContext;
        } spcatOptions;
    };
} LOCAL_DBUTIL_A;

typedef struct _LOCAL_DBUTIL_W {
    ULONG cbStruct;
    JET_SESID sesid;
    JET_DBID dbid;
    JET_TABLEID tableid;
    ULONG op;
    ULONG edbdump;
    JET_GRBIT grbitOptions;
    union {
        struct {
            const WCHAR *szDatabase;
            const WCHAR *szSLV;
            const WCHAR *szBackup;
            const WCHAR *szTable;
            const WCHAR *szIndex;
            const WCHAR *szIntegPrefix;
            LONG pgno;
            LONG iline;
            LONG lGeneration;
            LONG isec;
            LONG ib;
            LONG cRetry;
            void *pfnCallback;
            void *pvCallback;
        };
        struct {
            const WCHAR *szLog;
            const WCHAR *szBase;
            void *pvBuffer;
            LONG cbBuffer;
        } checksumlogfrommemory;
        struct {
            const WCHAR *szDatabase;
            ULONG pgnoFirst;
            ULONG pgnoLast;
            void *pfnSpaceCatCallback;
            void *pvContext;
        } spcatOptions;
    };
} LOCAL_DBUTIL_W;

_Static_assert(sizeof(LOCAL_DDLCHANGECOLUMN_A) == 24, "DDLCHANGECOLUMN_A");
_Static_assert(sizeof(LOCAL_DDLMAXCOLUMNSIZE_A) == 24, "DDLMAXCOLUMNSIZE_A");
_Static_assert(sizeof(LOCAL_DDLINDEXDENSITY_W) == 24, "DDLINDEXDENSITY_W");
_Static_assert(sizeof(LOCAL_PAGEINFO) == 48, "PAGEINFO");
_Static_assert(sizeof(LOCAL_PAGEINFO2) == 96, "PAGEINFO2");
_Static_assert(sizeof(LOCAL_LOGINFOMISC) == 80, "LOGINFOMISC");
_Static_assert(sizeof(LOCAL_LOGINFOMISC2) == 88, "LOGINFOMISC2");
_Static_assert(sizeof(LOCAL_LOGINFOMISC3) == 104, "LOGINFOMISC3");
_Static_assert(sizeof(LOCAL_DBUTIL_A) == 136, "DBUTIL_A");
_Static_assert(sizeof(LOCAL_DBUTIL_W) == 136, "DBUTIL_W");

static unsigned g_trace_reg = 0;
static unsigned g_trace_emits = 0;
static ULONG g_trace_last_tag = 0;
static JET_API_PTR g_trace_last_ul = 0;
static unsigned g_scan_cb = 0;
static JET_ERR g_scan_reenter_rc = 0;
static PFN_JetDatabaseScan g_pJetDatabaseScan = NULL;
static unsigned g_spcat_pages = 0;

static void JET_API trace_reg_cb(ULONG tag, const char *desc, JET_API_PTR *pul) {
    if (desc && desc[0] && pul) {
        ++g_trace_reg;
        *pul = (JET_API_PTR)(0x77000000ULL | (ULONGLONG)tag);
    }
}

static void JET_API trace_emit_cb(ULONG tag, const char *prefix, const char *msg, JET_API_PTR ul) {
    (void)prefix;
    if (msg && msg[0]) {
        ++g_trace_emits;
        g_trace_last_tag = tag;
        g_trace_last_ul = ul;
    }
}

static JET_ERR JET_API scan_cb(
    JET_SESID sesid, JET_DBID dbid, JET_TABLEID tableid, JET_CBTYP cbtyp,
    void *pvArg1, void *pvArg2, void *pvContext, JET_API_PTR ulUnused) {
    (void)tableid; (void)pvContext; (void)ulUnused;
    if (cbtyp == 0x8000 && pvArg1 && pvArg2) {
        ULONG cpg = *(ULONG *)pvArg2;
        if (cpg >= 1) {
            ++g_scan_cb;
            if (g_pJetDatabaseScan) {
                g_scan_reenter_rc = g_pJetDatabaseScan(sesid, dbid, NULL, 0, NULL, 0x10);
            }
        }
    }
    return JET_errSuccess;
}

static void JET_API spcat_cb(ULONG pgno, ULONG objid, ULONG flags, void *ctx) {
    (void)objid;
    if (pgno >= 1 && flags != 0 && ctx == (void *)(uintptr_t)0x5151) {
        ++g_spcat_pages;
    }
}

static ULONG ese_checksum_old(const unsigned char *buf, size_t len) {
    ULONG cs = 0x89abcdefU;
    for (size_t off = 4; off + 4 <= len; off += 4) {
        ULONG w = (ULONG)buf[off]
            | ((ULONG)buf[off + 1] << 8)
            | ((ULONG)buf[off + 2] << 16)
            | ((ULONG)buf[off + 3] << 24);
        cs ^= w;
    }
    return cs;
}

static ULONGLONG ese_checksum_new(const unsigned char *blk, size_t len, ULONG pgno, int is_hdr) {
    ULONG c_row = (ULONG)(len / 4);
    ULONG col_parity = 0, p = 0, q = 0;
    for (ULONG i = is_hdr ? 2 : 0; i < c_row; ++i) {
        size_t off = (size_t)i * 4;
        ULONG w = (ULONG)blk[off]
            | ((ULONG)blk[off + 1] << 8)
            | ((ULONG)blk[off + 2] << 16)
            | ((ULONG)blk[off + 3] << 24);
        col_parity ^= w;
        ULONG parity = (ULONG)__builtin_popcount(w) & 1U;
        ULONG mask = parity ? 0xffffffffU : 0U;
        p ^= mask & i;
        q ^= mask & ~i;
    }
    ULONG r = 0, s = 0;
    for (ULONG col = 0; col < 32; ++col) {
        ULONG mask = (col_parity & (1U << col)) ? 0xffffffffU : 0U;
        r ^= mask & col;
        s ^= mask & ~col;
    }
    ULONG row_mask = c_row - 1;
    ULONG ecc = ((q & row_mask) << 21) | ((s & 31U) << 16) | ((p & row_mask) << 5) | (r & 31U);
    return ((ULONGLONG)ecc << 32) | (ULONGLONG)(col_parity ^ pgno);
}

static void wr_u16(unsigned char *p, size_t off, unsigned short v) {
    p[off] = (unsigned char)(v & 0xff);
    p[off + 1] = (unsigned char)((v >> 8) & 0xff);
}

static void wr_u32(unsigned char *p, size_t off, ULONG v) {
    p[off] = (unsigned char)(v & 0xff);
    p[off + 1] = (unsigned char)((v >> 8) & 0xff);
    p[off + 2] = (unsigned char)((v >> 16) & 0xff);
    p[off + 3] = (unsigned char)((v >> 24) & 0xff);
}

static void wr_u64(unsigned char *p, size_t off, ULONGLONG v) {
    wr_u32(p, off, (ULONG)(v & 0xffffffffULL));
    wr_u32(p, off + 4, (ULONG)(v >> 32));
}

static ULONG rd_u32(const unsigned char *p, size_t off) {
    return (ULONG)p[off]
        | ((ULONG)p[off + 1] << 8)
        | ((ULONG)p[off + 2] << 16)
        | ((ULONG)p[off + 3] << 24);
}

static void build_log_hdr(unsigned char *hdr, ULONG gen, ULONG sig_seed) {
    memset(hdr, 0, 4096);
    wr_u32(hdr, 4, gen);
    wr_u16(hdr, 8, 512);
    wr_u16(hdr, 10, 2);
    wr_u16(hdr, 12, 2048);
    wr_u16(hdr, 14, 4096);
    wr_u32(hdr, 32, 6);
    wr_u32(hdr, 36, 3704);
    wr_u32(hdr, 40, 20);
    wr_u32(hdr, 44, sig_seed);
    memcpy(hdr + 56, "HOST", 4);
    hdr[639] = 0x02;
    wr_u32(hdr, 644, gen - 1);
    wr_u32(hdr, 648, 7);
    wr_u64(hdr, 653, 0x1122334455667788ULL);
    wr_u32(hdr, 667, 3);
    wr_u32(hdr, 0, ese_checksum_old(hdr, 4096));
}

static int write_all_file(const char *path, const unsigned char *data, DWORD len) {
    HANDLE h = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL);
    CloseHandle(h);
    return ok && written == len;
}

static int read_all_file(const char *path, unsigned char *data, DWORD len) {
    HANDLE h = CreateFileA(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD got = 0;
    BOOL ok = ReadFile(h, data, len, &got, NULL);
    CloseHandle(h);
    return ok && got == len;
}

static void to_wide(const char *src, WCHAR *dst, size_t cap) {
    size_t i = 0;
    for (; src[i] && i + 1 < cap; ++i) dst[i] = (WCHAR)(unsigned char)src[i];
    dst[i] = 0;
}

int main(void) {
    HMODULE dll = LoadLibraryA("esent.dll");
    CHECK(dll != NULL);

    // Core ESE APIs used as scaffolding
    GET_SDK_API(JetCreateInstanceA);
    GET_SDK_API(JetInit);
    GET_SDK_API(JetTerm);
    GET_SDK_API(JetBeginSessionA);
    GET_SDK_API(JetEndSession);
    GET_SDK_API(JetGetVersion);
    GET_SDK_API(JetBeginTransaction);
    GET_SDK_API(JetCommitTransaction);
    GET_SDK_API(JetRollback);
    GET_SDK_API(JetCreateDatabaseA);
    GET_SDK_API(JetAttachDatabaseA);
    GET_SDK_API(JetDetachDatabaseA);
    GET_SDK_API(JetOpenDatabaseA);
    GET_SDK_API(JetCloseDatabase);
    GET_SDK_API(JetCreateTableA);
    GET_SDK_API(JetOpenTableA);
    GET_SDK_API(JetCloseTable);
    GET_SDK_API(JetAddColumnA);
    GET_SDK_API(JetCreateIndexA);
    GET_SDK_API(JetPrepareUpdate);
    GET_SDK_API(JetSetColumn);
    GET_SDK_API(JetUpdate);
    GET_SDK_API(JetMove);
    GET_SDK_API(JetRetrieveColumn);
    GET_SDK_API(JetGetTableColumnInfoA);
    GET_SDK_API(JetGetTableIndexInfoA);

    // All 28 new providers
    GET_API(DebugExtensionInitialize, PFN_DebugExtensionInitialize);
    GET_API(JetTracing, PFN_JetTracing);
    GET_API(JetConvertDDL, PFN_JetConvertDDL);
    GET_API(JetConvertDDLA, PFN_JetConvertDDL);
    GET_API(JetConvertDDLW, PFN_JetConvertDDL);
    GET_API(JetBeginSurrogateBackup, PFN_JetBeginSurrogateBackup);
    GET_API(JetEndSurrogateBackup, PFN_JetEndSurrogateBackup);
    GET_API(JetDatabaseScan, PFN_JetDatabaseScan);
    GET_API(JetGetPageInfo, PFN_JetGetPageInfo);
    GET_API(JetGetPageInfo2, PFN_JetGetPageInfo);
    GET_API(JetGetLogFileInfo, PFN_JetGetLogFileInfoA);
    GET_API(JetGetLogFileInfoA, PFN_JetGetLogFileInfoA);
    GET_API(JetGetLogFileInfoW, PFN_JetGetLogFileInfoW);
    GET_API(JetRemoveLogfileA, PFN_JetRemoveLogfileA);
    GET_API(JetRemoveLogfileW, PFN_JetRemoveLogfileW);
    GET_API(JetGetDatabasePages, PFN_JetGetDatabasePages);
    GET_API(JetBeginDatabaseIncrementalReseed, PFN_JetBeginIncReseedA);
    GET_API(JetBeginDatabaseIncrementalReseedA, PFN_JetBeginIncReseedA);
    GET_API(JetBeginDatabaseIncrementalReseedW, PFN_JetBeginIncReseedW);
    GET_API(JetPatchDatabasePages, PFN_JetPatchPagesA);
    GET_API(JetPatchDatabasePagesA, PFN_JetPatchPagesA);
    GET_API(JetPatchDatabasePagesW, PFN_JetPatchPagesW);
    GET_API(JetEndDatabaseIncrementalReseed, PFN_JetEndIncReseedA);
    GET_API(JetEndDatabaseIncrementalReseedA, PFN_JetEndIncReseedA);
    GET_API(JetEndDatabaseIncrementalReseedW, PFN_JetEndIncReseedW);
    GET_API(JetDBUtilities, PFN_JetDBUtilities);
    GET_API(JetDBUtilitiesA, PFN_JetDBUtilities);
    GET_API(JetDBUtilitiesW, PFN_JetDBUtilities);

    // 1. DebugExtensionInitialize (positive + unaligned + negative)
    {
        unsigned char raw[12];
        memset(raw, 0x5A, sizeof(raw));
        ULONG *pver = (ULONG *)(raw + 1);
        ULONG *pflg = (ULONG *)(raw + 5);
        CHECK(pDebugExtensionInitialize(NULL, pflg) == E_INVALIDARG);
        CHECK(pDebugExtensionInitialize(pver, NULL) == E_INVALIDARG);
        CHECK(pDebugExtensionInitialize(pver, pflg) == S_OK);
        ULONG ver = 0, flg = 0xdeadbeefU;
        memcpy(&ver, pver, 4);
        memcpy(&flg, pflg, 4);
        CHECK(ver == 0x000A0000U && flg == 0U && raw[0] == 0x5A && raw[9] == 0x5A);
    }

    // 2. JetTracing (positive register/emit/filter + negative)
    {
        CHECK(pJetTracing(0, 0, 0) == JET_errInvalidParameter);
        CHECK(pJetTracing(2, 0, 1) == JET_errInvalidParameter);
        CHECK(pJetTracing(5, 4, 0) == JET_errInvalidParameter);
        CHECK(pJetTracing(6, 0, (JET_API_PTR)(uintptr_t)trace_reg_cb) == JET_errSuccess);
        CHECK(g_trace_reg == 59);
        CHECK(pJetTracing(7, 0, (JET_API_PTR)(uintptr_t)trace_emit_cb) == JET_errSuccess);
        CHECK(pJetTracing(1, 0, 1) == JET_errSuccess);
        CHECK(pJetTracing(3, 0, 0) == JET_errSuccess);
        CHECK(pJetTracing(2, 4, 1) == JET_errSuccess); // JET_tracetagAPI
        CHECK(pJetTracing(4, 0, (JET_API_PTR)(uintptr_t)"ZERO:") == JET_errSuccess);
    }

    // Prepare temp directory in guest VFS
    char tmp_dir[MAX_PATH];
    DWORD n_tmp = GetTempPathA(MAX_PATH, tmp_dir);
    CHECK(n_tmp > 0 && n_tmp < MAX_PATH - 64);
    char base_dir[MAX_PATH];
    snprintf(base_dir, sizeof(base_dir), "%szero_ese_%lu", tmp_dir, GetCurrentProcessId());
    CreateDirectoryA(base_dir, NULL);

    JET_INSTANCE inst = JET_instanceNil;
    CHECK(pJetCreateInstanceA(&inst, "ZeroEseInst") == JET_errSuccess);
    // Negative: Surrogate backup before JetInit
    CHECK(pJetBeginSurrogateBackup(inst, 1, 1, 0) == JET_errNotInitialized);
    CHECK(pJetInit(&inst) == JET_errSuccess);

    JET_SESID sid = JET_sesidNil;
    CHECK(pJetBeginSessionA(inst, &sid, NULL, NULL) == JET_errSuccess);
    ULONG ver = 0;
    unsigned before_emits = g_trace_emits;
    CHECK(pJetGetVersion(sid, &ver) == JET_errSuccess);
    CHECK(g_trace_emits > before_emits && g_trace_last_tag == 4 && g_trace_last_ul == 0x77000004ULL);
    // Thread filter -1 mutes trace emission
    CHECK(pJetTracing(8, 0, (JET_API_PTR)0xffffffffU) == JET_errSuccess);
    unsigned muted_emits = g_trace_emits;
    CHECK(pJetGetVersion(sid, &ver) == JET_errSuccess);
    CHECK(g_trace_emits == muted_emits);
    // Disable tracing cleanly
    CHECK(pJetTracing(8, 0, 0) == JET_errSuccess);
    CHECK(pJetTracing(7, 0, 0) == JET_errSuccess);
    CHECK(pJetTracing(1, 0, 0) == JET_errSuccess);

    // Create DB1 and DB2
    char db1_path[MAX_PATH], db2_path[MAX_PATH], defrag_path[MAX_PATH];
    WCHAR db1_w[MAX_PATH], defrag_w[MAX_PATH];
    snprintf(db1_path, sizeof(db1_path), "%s\\db1.edb", base_dir);
    snprintf(db2_path, sizeof(db2_path), "%s\\db2.edb", base_dir);
    snprintf(defrag_path, sizeof(defrag_path), "%s\\defrag.edb", base_dir);
    to_wide(db1_path, db1_w, MAX_PATH);
    to_wide(defrag_path, defrag_w, MAX_PATH);

    JET_DBID db1 = 0, db2 = 0;
    CHECK(pJetCreateDatabaseA(sid, db1_path, NULL, &db1, 0) == JET_errSuccess);
    CHECK(pJetCreateDatabaseA(sid, db2_path, NULL, &db2, 0) == JET_errSuccess);

    // 3. JetConvertDDL / JetConvertDDLA / JetConvertDDLW
    {
        JET_TABLEID tid = 0;
        CHECK(pJetCreateTableA(sid, db1, "Items", 0, 80, &tid) == JET_errSuccess);
        JET_COLUMNDEF ctext = { sizeof(JET_COLUMNDEF), 0, JET_coltypText, 0, 0, 1252, 0, 8, 0 };
        JET_COLUMNDEF cnum = { sizeof(JET_COLUMNDEF), 0, JET_coltypShort, 0, 0, 0, 0, 2, JET_bitColumnFixed };
        JET_COLUMNID cid_text = 0, cid_num = 0;
        CHECK(pJetAddColumnA(sid, tid, "Name", &ctext, NULL, 0, &cid_text) == JET_errSuccess);
        CHECK(pJetAddColumnA(sid, tid, "Val", &cnum, NULL, 0, &cid_num) == JET_errSuccess);
        CHECK(pJetCreateIndexA(sid, tid, "ByVal", 0, "+Val\0", 6, 80) == JET_errSuccess);

        CHECK(pJetBeginTransaction(sid) == JET_errSuccess);
        CHECK(pJetPrepareUpdate(sid, tid, JET_prepInsert) == JET_errSuccess);
        unsigned short v1 = 111;
        CHECK(pJetSetColumn(sid, tid, cid_num, &v1, 2, 0, NULL) == JET_errSuccess);
        // Variable-length text truncates to cbMax until the DDL change.
        CHECK(pJetSetColumn(sid, tid, cid_text, "1234567890", 10, 0, NULL) == JET_wrnColumnMaxTruncated);
        CHECK(pJetSetColumn(sid, tid, cid_text, "one", 3, 0, NULL) == JET_errSuccess);
        CHECK(pJetUpdate(sid, tid, NULL, 0, NULL) == JET_errSuccess);
        CHECK(pJetCommitTransaction(sid, 0) == JET_errSuccess);

        // Negative DDL checks
        LOCAL_DDLMAXCOLUMNSIZE_A shrink = { "Items", "Name", 4 };
        CHECK(pJetConvertDDLA(sid, db1, 5, &shrink, 12) == JET_errInvalidParameter);
        CHECK(pJetConvertDDLA(sid, db1, 5, &shrink, sizeof(shrink)) == JET_errInvalidParameter);
        CHECK(pJetConvertDDLA(sid, db1, 99, &shrink, sizeof(shrink)) == JET_errInvalidParameter);

        // Positive: grow cbMax via JetConvertDDL (unaligned)
        unsigned char unaligned[32];
        LOCAL_DDLMAXCOLUMNSIZE_A grow = { "Items", "Name", 32 };
        memcpy(unaligned + 1, &grow, sizeof(grow));
        CHECK(pJetConvertDDL(sid, db1, 5, unaligned + 1, sizeof(grow)) == JET_errSuccess);

        CHECK(pJetBeginTransaction(sid) == JET_errSuccess);
        CHECK(pJetPrepareUpdate(sid, tid, JET_prepInsert) == JET_errSuccess);
        CHECK(pJetSetColumn(sid, tid, cid_text, "1234567890", 10, 0, NULL) == JET_errSuccess);
        CHECK(pJetUpdate(sid, tid, NULL, 0, NULL) == JET_errSuccess);
        CHECK(pJetCommitTransaction(sid, 0) == JET_errSuccess);

        // Positive: change column type Short -> Long via JetConvertDDLW + verify rollback
        LOCAL_DDLCHANGECOLUMN_W widen = { L"Items", L"Val", JET_coltypLong, JET_bitColumnFixed };
        CHECK(pJetBeginTransaction(sid) == JET_errSuccess);
        CHECK(pJetConvertDDLW(sid, db1, 2, &widen, sizeof(widen)) == JET_errSuccess);
        JET_COLUMNDEF info = {0};
        CHECK(pJetGetTableColumnInfoA(sid, tid, "Val", &info, sizeof(info), 0) == JET_errSuccess);
        CHECK(info.coltyp == JET_coltypLong && info.cbMax == 4);
        CHECK(pJetRollback(sid, 0) == JET_errSuccess);
        CHECK(pJetGetTableColumnInfoA(sid, tid, "Val", &info, sizeof(info), 0) == JET_errSuccess);
        CHECK(info.coltyp == JET_coltypShort);

        // Positive & negative: change index density via JetConvertDDLW
        LOCAL_DDLINDEXDENSITY_W bad_den = { L"Items", L"ByVal", 10 };
        CHECK(pJetConvertDDLW(sid, db1, 6, &bad_den, sizeof(bad_den)) == -1307);
        LOCAL_DDLINDEXDENSITY_W good_den = { L"Items", L"ByVal", 95 };
        CHECK(pJetConvertDDLW(sid, db1, 6, &good_den, sizeof(good_den)) == JET_errSuccess);
        ULONG den_out = 0;
        CHECK(pJetGetTableIndexInfoA(sid, tid, "ByVal", &den_out, sizeof(den_out), 5) == JET_errSuccess);
        CHECK(den_out == 95);

        CHECK(pJetCloseTable(sid, tid) == JET_errSuccess);
    }

    // 4. JetBeginSurrogateBackup / JetEndSurrogateBackup
    {
        CHECK(pJetBeginSurrogateBackup(inst, 3, 2, 0) == JET_errInvalidParameter);
        CHECK(pJetBeginSurrogateBackup(inst, 1, 999, 0) == JET_errInvalidParameter);
        CHECK(pJetBeginSurrogateBackup(inst, 1, 2, 0x8000) == JET_errInvalidGrbit);
        CHECK(pJetEndSurrogateBackup(inst, 1) == -520);

        CHECK(pJetBeginSurrogateBackup(inst, 1, 2, 0) == JET_errSuccess);
        CHECK(pJetBeginSurrogateBackup(inst, 1, 2, 0) == -505);
        CHECK(pJetEndSurrogateBackup(inst, 0) == JET_errInvalidParameter);
        CHECK(pJetEndSurrogateBackup(inst, 3) == JET_errInvalidParameter);
        CHECK(pJetEndSurrogateBackup(inst, 2) == JET_errSuccess); // Abort

        CHECK(pJetBeginSurrogateBackup(inst, 1, 2, 0) == JET_errSuccess);
        CHECK(pJetEndSurrogateBackup(inst, 1) == JET_errSuccess); // Normal
        CHECK(pJetEndSurrogateBackup(inst, 1) == -520);
    }

    // 5. JetDatabaseScan
    {
        g_pJetDatabaseScan = pJetDatabaseScan;
        CHECK(pJetDatabaseScan(sid, db1, NULL, 0, NULL, 0) == JET_errInvalidGrbit);
        CHECK(pJetDatabaseScan(sid, db1, NULL, 0, NULL, 0x30) == JET_errInvalidGrbit);
        CHECK(pJetDatabaseScan(sid, db1, NULL, 0, NULL, 0x20) == 2003);

        ULONG secs = 5;
        CHECK(pJetDatabaseScan(sid, db1, &secs, 0, scan_cb, 0x10) == JET_errSuccess);
        CHECK(g_scan_cb == 1 && g_scan_reenter_rc == 2002);

        CHECK(pJetDatabaseScan(sid, db1, NULL, 0, NULL, 0x80) == JET_errSuccess);
        CHECK(pJetDatabaseScan(sid, db1, NULL, 0, NULL, 0x10) == 2002);
        CHECK(pJetDatabaseScan(sid, db1, &secs, 0, NULL, 0x20) == JET_errSuccess);
        CHECK(pJetDatabaseScan(sid, db1, NULL, 0, NULL, 0x20) == 2003);
    }

    // 6. JetGetPageInfo / JetGetPageInfo2 (OldFormat + NewFormat ECC + 1-bit fix)
    {
        unsigned char *pages = (unsigned char *)VirtualAlloc(
            NULL, 8192, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(pages != NULL);
        // Page 0: zeroed; Page 1: new-format ECC page (pgno = 7)
        unsigned char *p1 = pages + 4096;
        wr_u64(p1, 8, 0x12345678ULL);
        wr_u32(p1, 36, 0x2000U); // fPageNewChecksumFormat
        memcpy(p1 + 100, "ESEPAGE!", 8);
        ULONGLONG cs = ese_checksum_new(p1, 4096, 7, 1);
        wr_u64(p1, 0, cs);

        LOCAL_PAGEINFO pi[2];
        memset(pi, 0, sizeof(pi));
        pi[0].pgno = 1;
        pi[1].pgno = 7;
        CHECK(pJetGetPageInfo(pages, 8192, pi, sizeof(pi), 0, 0) == JET_errSuccess);
        CHECK(pi[0].flagsBits == 0 && pi[0].dbtime == 0xfffffffffffffffeULL);
        CHECK(pi[1].flagsBits == 1 && pi[1].checksumActual == cs && pi[1].dbtime == 0x12345678ULL);

        // Negative: misaligned pages, invalid info level for JetGetPageInfo, bad grbit
        CHECK(pJetGetPageInfo(pages + 16, 4096, &pi[0], sizeof(pi[0]), 0, 0) == JET_errInvalidParameter);
        CHECK(pJetGetPageInfo(pages, 4096, &pi[0], sizeof(pi[0]), 0, 1) == JET_errInvalidParameter);
        CHECK(pJetGetPageInfo2(pages, 4096, &pi[0], sizeof(pi[0]), 0x80, 0) == JET_errInvalidGrbit);

        // Flip 1 bit -> JetGetPageInfo2 reports JET_errReadVerifyFailure (-1018) and correctable bit (3)
        p1[100] ^= 0x04;
        LOCAL_PAGEINFO2 pi2[2];
        memset(pi2, 0, sizeof(pi2));
        pi2[0].pageInfo.pgno = 1;
        pi2[1].pageInfo.pgno = 7;
        CHECK(pJetGetPageInfo2(pages, 8192, pi2, sizeof(pi2), 1, 1) == -1018);
        CHECK(pi2[1].pageInfo.flagsBits == 3 && p1[100] == 'E');

        VirtualFree(pages, 0, MEM_RELEASE);
    }

    // 7. JetGetLogFileInfo / A / W and JetRemoveLogfileA / W
    {
        unsigned char log_hdr[4096];
        build_log_hdr(log_hdr, 5, 0xCAFEBABEU);
        char log_path[MAX_PATH], dirty_path[MAX_PATH];
        WCHAR log_w[MAX_PATH], dirty_w[MAX_PATH];
        snprintf(log_path, sizeof(log_path), "%s\\edb00005.log", base_dir);
        snprintf(dirty_path, sizeof(dirty_path), "%s\\dirty.edb", base_dir);
        to_wide(log_path, log_w, MAX_PATH);
        to_wide(dirty_path, dirty_w, MAX_PATH);
        CHECK(write_all_file(log_path, log_hdr, 4096));

        LOCAL_LOGINFOMISC m1 = {0};
        LOCAL_LOGINFOMISC2 m2 = {0};
        LOCAL_LOGINFOMISC3 m3 = {0};
        CHECK(pJetGetLogFileInfo(log_path, &m1, sizeof(m1), 0) == JET_errSuccess);
        CHECK(m1.ulGeneration == 5 && m1.ulVersionMajor == 6 && m1.cbDatabasePageSize == 4096);
        CHECK(pJetGetLogFileInfoA(log_path, &m2, sizeof(m2), 1) == JET_errSuccess);
        CHECK(m2.base.ulGeneration == 5 && m2.lgposCheckpoint.lGeneration == 4);
        CHECK(pJetGetLogFileInfoW(log_w, &m3, sizeof(m3), 2) == JET_errSuccess);
        CHECK(m3.ulVersionUpdateMajor == 20 && m3.ulVersionUpdateMinor == 7
            && m3.checksumPrevLogAllSegments == 0x1122334455667788ULL);
        // Negative: bad size, bad level
        CHECK(pJetGetLogFileInfoA(log_path, &m1, 16, 0) == JET_errInvalidBufferSize);
        CHECK(pJetGetLogFileInfoW(log_w, &m1, sizeof(m1), 9) == JET_errInvalidParameter);

        // Build dirty-shutdown binary DBFILEHDR (2 pages) matching signLog
        unsigned char db_hdr[8192];
        memset(db_hdr, 0, sizeof(db_hdr));
        wr_u32(db_hdr, 52, 2); // JET_dbstateDirtyShutdown
        memcpy(db_hdr + 108, log_hdr + 44, 28); // signLog
        wr_u32(db_hdr, 140, 5); // bkinfoFullPrev gen=5
        wr_u32(db_hdr, 236, 4096); // cbPageSize
        wr_u32(db_hdr, 300, 3); // lGenMaxRequired
        wr_u32(db_hdr, 416, 5); // lGenMaxCommitted
        wr_u32(db_hdr, 536, 5); // lGenRecovering
        wr_u32(db_hdr, 0, ese_checksum_old(db_hdr, 4096));
        memcpy(db_hdr + 4096, db_hdr, 4096);
        CHECK(write_all_file(dirty_path, db_hdr, 8192));

        CHECK(pJetRemoveLogfileA(dirty_path, log_path, 1) == JET_errInvalidParameter);
        CHECK(pJetRemoveLogfileA(dirty_path, log_path, 0) == JET_errSuccess);
        unsigned char after_hdr[8192];
        CHECK(read_all_file(dirty_path, after_hdr, 8192));
        CHECK(rd_u32(after_hdr, 416) == 4 && rd_u32(after_hdr, 536) == 0 && rd_u32(after_hdr, 140) == 0);
        CHECK(rd_u32(after_hdr, 0) == ese_checksum_old(after_hdr, 4096));
        CHECK(memcmp(after_hdr, after_hdr + 4096, 4096) == 0);
        // Removing gen 5 again (> max committed 4) succeeds harmlessly via W variant
        CHECK(pJetRemoveLogfileW(dirty_w, log_w, 0) == JET_errSuccess);
        CHECK(pJetRemoveLogfileW(dirty_w, log_w, 2) == JET_errInvalidParameter);

        DeleteFileA(log_path);
        DeleteFileA(dirty_path);
    }

    // 8. JetGetDatabasePages + JetBegin/Patch/EndDatabaseIncrementalReseed{,A,W}
    {
        // Populate DB2 with row value 222
        JET_TABLEID tid2 = 0;
        CHECK(pJetCreateTableA(sid, db2, "Items", 0, 80, &tid2) == JET_errSuccess);
        JET_COLUMNDEF cnum = { sizeof(JET_COLUMNDEF), 0, JET_coltypLong, 0, 0, 0, 0, 4, JET_bitColumnFixed };
        JET_COLUMNID cid = 0;
        CHECK(pJetAddColumnA(sid, tid2, "Val", &cnum, NULL, 0, &cid) == JET_errSuccess);
        CHECK(pJetPrepareUpdate(sid, tid2, JET_prepInsert) == JET_errSuccess);
        ULONG v2 = 222;
        CHECK(pJetSetColumn(sid, tid2, cid, &v2, 4, 0, NULL) == JET_errSuccess);
        CHECK(pJetUpdate(sid, tid2, NULL, 0, NULL) == JET_errSuccess);
        CHECK(pJetCloseTable(sid, tid2) == JET_errSuccess);

        unsigned char *buf = (unsigned char *)VirtualAlloc(
            NULL, 16384, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(buf != NULL);
        ULONG actual = 0;
        // Negative JetGetDatabasePages checks
        CHECK(pJetGetDatabasePages(sid, db2, 0, 1, buf, 4096, &actual, 0) == JET_errInvalidParameter);
        CHECK(pJetGetDatabasePages(sid, db2, 1, 1, buf + 8, 4096, &actual, 0) == JET_errInvalidParameter);
        CHECK(pJetGetDatabasePages(sid, db2, 1, 2, buf, 4096, &actual, 0) == JET_errBufferTooSmall);
        CHECK(pJetGetDatabasePages(sid, db2, 1, 1, buf, 4096, &actual, 1) == JET_errInvalidGrbit);
        // Positive read
        CHECK(pJetGetDatabasePages(sid, db2, 1, 4, buf, 16384, &actual, 0) == JET_errSuccess);
        CHECK(actual >= 4096 && (actual % 4096) == 0);
        ULONG cpg = actual / 4096;

        // Close & detach DB1 so incremental reseed can patch it
        CHECK(pJetCloseDatabase(sid, db1, 0) == JET_errSuccess);
        CHECK(pJetDetachDatabaseA(sid, db1_path) == JET_errSuccess);

        // Negative: patch before begin -> -1227
        CHECK(pJetPatchDatabasePages(inst, db1_path, 1, cpg, buf, actual, 0) == -1227);
        CHECK(pJetBeginDatabaseIncrementalReseed(inst, db1_path, 1, 0x80) == JET_errInvalidGrbit);

        // Cancel round-trip using unsuffixed + A variants
        CHECK(pJetBeginDatabaseIncrementalReseed(inst, db1_path, 1, 0) == JET_errSuccess);
        CHECK(pJetPatchDatabasePagesA(inst, db1_path, 1, cpg, buf, actual, 0) == JET_errSuccess);
        CHECK(pJetEndDatabaseIncrementalReseed(inst, db1_path, 1, 0, 0, 1) == JET_errInvalidParameter);
        CHECK(pJetEndDatabaseIncrementalReseedA(inst, db1_path, 0, 0, 0, 1) == JET_errSuccess);

        // Full reseed round-trip using A/W variants
        CHECK(pJetBeginDatabaseIncrementalReseedA(inst, db1_path, 1, 0) == JET_errSuccess);
        CHECK(pJetBeginDatabaseIncrementalReseedW(inst, db1_w, 1, 0) == JET_errSuccess); // idempotent
        CHECK(pJetPatchDatabasePagesW(inst, db1_w, 1, cpg, buf, actual, 0) == JET_errSuccess);
        CHECK(pJetEndDatabaseIncrementalReseedW(inst, db1_w, 1, 1, 2, 0) == JET_errSuccess);

        // Re-attach DB1 and verify row 222 from DB2 is now present!
        CHECK(pJetAttachDatabaseA(sid, db1_path, 0) == JET_errSuccess);
        CHECK(pJetOpenDatabaseA(sid, db1_path, NULL, &db1, 0) == JET_errSuccess);
        JET_TABLEID tid1 = 0;
        CHECK(pJetOpenTableA(sid, db1, "Items", NULL, 0, 0, &tid1) == JET_errSuccess);
        CHECK(pJetMove(sid, tid1, JET_MoveFirst, 0) == JET_errSuccess);
        ULONG out_v = 0, out_cb = 0;
        CHECK(pJetRetrieveColumn(sid, tid1, 1, &out_v, 4, &out_cb, 0, NULL) == JET_errSuccess);
        CHECK(out_v == 222 && out_cb == 4);
        CHECK(pJetCloseTable(sid, tid1) == JET_errSuccess);

        VirtualFree(buf, 0, MEM_RELEASE);
    }

    // 9. JetDBUtilities / JetDBUtilitiesA / JetDBUtilitiesW
    {
        LOCAL_DBUTIL_A ua;
        memset(&ua, 0, sizeof(ua));
        // Negative: bad cbStruct
        ua.cbStruct = 16;
        CHECK(pJetDBUtilities(&ua) == JET_errInvalidParameter);

        // Positive: opDBUTILConsistency (0) via JetDBUtilities
        ua.cbStruct = sizeof(ua);
        ua.sesid = sid;
        ua.op = 0;
        ua.szDatabase = db1_path;
        CHECK(pJetDBUtilities(&ua) == JET_errSuccess);

        // Positive: opDBUTILDumpSpaceCategory (27) via JetDBUtilitiesA
        memset(&ua, 0, sizeof(ua));
        ua.cbStruct = sizeof(ua);
        ua.sesid = sid;
        ua.op = 27;
        ua.spcatOptions.szDatabase = db1_path;
        ua.spcatOptions.pgnoFirst = 1;
        ua.spcatOptions.pgnoLast = 4;
        ua.spcatOptions.pfnSpaceCatCallback = (void *)(uintptr_t)spcat_cb;
        ua.spcatOptions.pvContext = (void *)(uintptr_t)0x5151;
        g_spcat_pages = 0;
        CHECK(pJetDBUtilitiesA(&ua) == JET_errSuccess);
        CHECK(g_spcat_pages == 4);

        // Positive & negative: opDBUTILChecksumLogFromMemory (23) via JetDBUtilitiesA
        unsigned char mem_log[4096];
        build_log_hdr(mem_log, 9, 0x99887766U);
        memset(&ua, 0, sizeof(ua));
        ua.cbStruct = sizeof(ua);
        ua.op = 23;
        ua.checksumlogfrommemory.pvBuffer = mem_log;
        ua.checksumlogfrommemory.cbBuffer = 4096;
        CHECK(pJetDBUtilitiesA(&ua) == JET_errSuccess);
        mem_log[128] ^= 0x55;
        CHECK(pJetDBUtilitiesA(&ua) == -501);

        // Positive: opDBUTILDBDefragment (18) via JetDBUtilitiesW
        LOCAL_DBUTIL_W uw;
        memset(&uw, 0, sizeof(uw));
        uw.cbStruct = sizeof(uw);
        uw.sesid = sid;
        uw.op = 18;
        uw.szDatabase = db1_w;
        uw.szBackup = defrag_w;
        CHECK(pJetDBUtilitiesW(&uw) == JET_errSuccess);
        CHECK(GetFileAttributesA(defrag_path) != INVALID_FILE_ATTRIBUTES);
    }

    CHECK(pJetCloseDatabase(sid, db1, 0) == JET_errSuccess);
    CHECK(pJetCloseDatabase(sid, db2, 0) == JET_errSuccess);
    CHECK(pJetEndSession(sid, 0) == JET_errSuccess);
    CHECK(pJetTerm(inst) == JET_errSuccess);

    DeleteFileA(db1_path);
    DeleteFileA(db2_path);
    DeleteFileA(defrag_path);
    RemoveDirectoryA(base_dir);

    puts("PASS zero_ese");
    return 0;
}
