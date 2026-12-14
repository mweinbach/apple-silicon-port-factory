// Dynamic Win64 guest test for odbc32.dll!PostODBCComponentError and
// odbc32.dll!PostODBCError (msg187).
//
// Exercises:
//   - Named-only resolution (must not hijack Wine ordinals #89/#90/#93/#94)
//   - Verified 40-byte (0x28) PostODBCComponentErrorParams ABI layout & unaligned reads
//   - Bounded guest VFS data-file loading of %SystemRoot%\System32\odbcint.dll
//     RT_STRING resources (both PE32+ 0x20B and PE32 0x10B, NO code loading)
//   - Negative & invalid-data cases: missing file, non-PE garbage, truncated PE,
//     corrupt signature, missing SQLSTATE/message IDs, malformed SQLSTATE,
//     signed-16-bit negative IDs (0x8000), NULL/bad cbSize/PAGE_NOACCESS/straddling
//     params, NULL/bogus/freed handles -> zero invented fallback strings, LastError preserved
//   - ODBC 2.x (wStateId + 1) vs ODBC 3.x / 3.80 / default ENV (wStateId + 2)
//   - wMsgId == 0xFFFF reuse of wStateId vs explicit wMsgId override
//   - Component+message concatenation & 511-WCHAR (0x200 - 1) truncation
//   - Live ENV/DBC/STMT/DESC handles, SQLGetDiagRecA/W, SQLGetDiagFieldW, SQLErrorW,
//     SearchStatusCode, ValidateErrorQueue callback, VFreeErrors
//   - LockHandle same-thread re-entrancy and cross-thread mutual exclusion
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <sql.h>
#include <sqlext.h>

#ifndef SQL_OV_ODBC3_80
#define SQL_OV_ODBC3_80 380UL
#endif
#ifndef SQL_ROW_NUMBER_UNKNOWN
#define SQL_ROW_NUMBER_UNKNOWN (-2)
#endif
#ifndef SQL_COLUMN_NUMBER_UNKNOWN
#define SQL_COLUMN_NUMBER_UNKNOWN (-2)
#endif

#define PAGE_STRIDE 0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

typedef struct _POST_ODBC_COMPONENT_ERROR_PARAMS {
    ULONG        cbSize;
    ULONG        _pad0;
    SQLHANDLE    hHandle;
    SQLUSMALLINT idComponent;
    SQLUSMALLINT wStateId;
    SQLUSMALLINT wMsgId;
    USHORT       _pad1;
    SQLLEN       rowNumber;
    SQLINTEGER   colNumber;
    ULONG        _pad2;
} POST_ODBC_COMPONENT_ERROR_PARAMS;

_Static_assert(sizeof(POST_ODBC_COMPONENT_ERROR_PARAMS) == 0x28, "PostODBCComponentErrorParams size");
_Static_assert(offsetof(POST_ODBC_COMPONENT_ERROR_PARAMS, cbSize) == 0x00, "cbSize offset");
_Static_assert(offsetof(POST_ODBC_COMPONENT_ERROR_PARAMS, hHandle) == 0x08, "hHandle offset");
_Static_assert(offsetof(POST_ODBC_COMPONENT_ERROR_PARAMS, idComponent) == 0x10, "idComponent offset");
_Static_assert(offsetof(POST_ODBC_COMPONENT_ERROR_PARAMS, wStateId) == 0x12, "wStateId offset");
_Static_assert(offsetof(POST_ODBC_COMPONENT_ERROR_PARAMS, wMsgId) == 0x14, "wMsgId offset");
_Static_assert(offsetof(POST_ODBC_COMPONENT_ERROR_PARAMS, rowNumber) == 0x18, "rowNumber offset");
_Static_assert(offsetof(POST_ODBC_COMPONENT_ERROR_PARAMS, colNumber) == 0x20, "colNumber offset");

typedef VOID (WINAPI *fn_PostODBCComponentError)(const POST_ODBC_COMPONENT_ERROR_PARAMS *);
typedef VOID (WINAPI *fn_PostODBCError)(SQLUSMALLINT, SQLHANDLE, SQLUSMALLINT, SQLUSMALLINT);
typedef VOID (WINAPI *fn_LockHandle)(SQLHANDLE, SQLINTEGER, BOOL);
typedef BOOL (WINAPI *fn_SearchStatusCode)(SQLHANDLE, LPCWSTR);
typedef VOID (WINAPI *fn_VFreeErrors)(SQLHANDLE);
typedef BOOL (WINAPI *fn_ValidateStateCallback)(LPCWSTR);
typedef BOOL (WINAPI *fn_ValidateErrorQueue)(SQLHANDLE, fn_ValidateStateCallback);

typedef struct _ResStr {
    uint16_t       id;
    const wchar_t *text;
} ResStr;

static void put16(BYTE *buf, size_t off, uint16_t v) {
    buf[off]     = (BYTE)(v & 0xFFu);
    buf[off + 1] = (BYTE)((v >> 8) & 0xFFu);
}

static void put32(BYTE *buf, size_t off, uint32_t v) {
    buf[off]     = (BYTE)(v & 0xFFu);
    buf[off + 1] = (BYTE)((v >> 8) & 0xFFu);
    buf[off + 2] = (BYTE)((v >> 16) & 0xFFu);
    buf[off + 3] = (BYTE)((v >> 24) & 0xFFu);
}

/* Builds a valid synthetic PE32 or PE32+ resource-only DLL with RT_STRING blocks. */
static size_t build_synthetic_odbcint_pe(
    int pe32_plus,
    uint16_t lang_id,
    const ResStr *entries,
    size_t entry_count,
    BYTE *out,
    size_t out_cap
) {
    enum { MAX_BLOCKS = 16, RSRC_RVA = 0x1000u, RSRC_RAW_OFF = 0x200u };
    uint16_t block_ids[MAX_BLOCKS];
    const wchar_t *block_strs[MAX_BLOCKS][16];
    size_t block_count = 0;

    for (size_t i = 0; i < entry_count; i++) {
        uint16_t bid = (uint16_t)((entries[i].id >> 4) + 1u);
        size_t slot = (size_t)(entries[i].id & 0x0Fu);
        size_t bi = block_count;
        for (size_t j = 0; j < block_count; j++) {
            if (block_ids[j] == bid) {
                bi = j;
                break;
            }
        }
        if (bi == block_count) {
            if (block_count >= MAX_BLOCKS) return 0;
            block_ids[block_count] = bid;
            for (size_t s = 0; s < 16; s++) block_strs[block_count][s] = NULL;
            block_count++;
        }
        block_strs[bi][slot] = entries[i].text;
    }
    if (block_count == 0) return 0;

    /* Sort block IDs ascending (standard PE resource directory ordering). */
    for (size_t i = 0; i < block_count; i++) {
        for (size_t j = i + 1; j < block_count; j++) {
            if (block_ids[j] < block_ids[i]) {
                uint16_t tmp_id = block_ids[i];
                block_ids[i] = block_ids[j];
                block_ids[j] = tmp_id;
                for (size_t s = 0; s < 16; s++) {
                    const wchar_t *tmp_s = block_strs[i][s];
                    block_strs[i][s] = block_strs[j][s];
                    block_strs[j][s] = tmp_s;
                }
            }
        }
    }

    size_t name_dir_off      = 16u + 8u;
    size_t lang_dirs_base    = name_dir_off + 16u + block_count * 8u;
    size_t data_entries_base = lang_dirs_base + block_count * 24u;
    size_t rsrc_pos          = (data_entries_base + block_count * 16u + 3u) & ~(size_t)3u;

    static BYTE rsrc[16384];
    if (rsrc_pos >= sizeof(rsrc)) return 0;
    memset(rsrc, 0, sizeof(rsrc));

    /* Level 0: Root directory (1 ID entry: RT_STRING = 6 -> name_dir_off) */
    put16(rsrc, 14u, 1u);
    put32(rsrc, 16u, 6u);
    put32(rsrc, 20u, 0x80000000u | (uint32_t)name_dir_off);

    /* Level 1: Block directory */
    put16(rsrc, name_dir_off + 14u, (uint16_t)block_count);

    for (size_t i = 0; i < block_count; i++) {
        size_t lang_dir_off   = lang_dirs_base + i * 24u;
        size_t data_entry_off = data_entries_base + i * 16u;

        put32(rsrc, name_dir_off + 16u + i * 8u, (uint32_t)block_ids[i]);
        put32(rsrc, name_dir_off + 20u + i * 8u, 0x80000000u | (uint32_t)lang_dir_off);

        put16(rsrc, lang_dir_off + 14u, 1u);
        put32(rsrc, lang_dir_off + 16u, (uint32_t)lang_id);
        put32(rsrc, lang_dir_off + 20u, (uint32_t)data_entry_off);

        rsrc_pos = (rsrc_pos + 3u) & ~(size_t)3u;
        size_t blob_off = rsrc_pos;
        for (size_t s = 0; s < 16; s++) {
            const wchar_t *w = block_strs[i][s];
            size_t len = w ? wcslen(w) : 0u;
            if (rsrc_pos + 2u + len * 2u > sizeof(rsrc)) return 0;
            put16(rsrc, rsrc_pos, (uint16_t)len);
            rsrc_pos += 2u;
            for (size_t k = 0; k < len; k++) {
                put16(rsrc, rsrc_pos, (uint16_t)w[k]);
                rsrc_pos += 2u;
            }
        }
        size_t blob_len = rsrc_pos - blob_off;
        put32(rsrc, data_entry_off,      (uint32_t)(RSRC_RVA + blob_off));
        put32(rsrc, data_entry_off + 4u, (uint32_t)blob_len);
    }

    uint32_t rsrc_vsize    = (uint32_t)rsrc_pos;
    uint32_t rsrc_raw_size = (uint32_t)((rsrc_pos + 0x1FFu) & ~(size_t)0x1FFu);
    uint32_t size_of_image = RSRC_RVA + ((rsrc_vsize + 0xFFFu) & ~0xFFFu);
    size_t total_size      = (size_t)RSRC_RAW_OFF + (size_t)rsrc_raw_size;
    if (total_size > out_cap) return 0;

    memset(out, 0, total_size);
    out[0] = 'M';
    out[1] = 'Z';
    put32(out, 0x3Cu, 0x40u);
    out[0x40] = 'P';
    out[0x41] = 'E';

    uint16_t machine     = pe32_plus ? 0x8664u : 0x014Cu;
    uint16_t opt_size    = pe32_plus ? 240u    : 224u;
    uint16_t opt_magic   = pe32_plus ? 0x020Bu : 0x010Bu;
    size_t   num_rva_rel = pe32_plus ? 108u    : 92u;
    size_t   dd_rel      = pe32_plus ? 112u    : 96u;

    put16(out, 0x44u, machine);
    put16(out, 0x46u, 1u);
    put16(out, 0x54u, opt_size);
    put16(out, 0x56u, 0x2102u);

    size_t opt_off = 0x58u;
    put16(out, opt_off, opt_magic);
    put32(out, opt_off + 56u, size_of_image);
    put32(out, opt_off + 60u, RSRC_RAW_OFF);
    put32(out, opt_off + num_rva_rel, 16u);
    put32(out, opt_off + dd_rel + 16u, RSRC_RVA);
    put32(out, opt_off + dd_rel + 20u, rsrc_vsize);

    size_t sec_off = opt_off + opt_size;
    memcpy(out + sec_off, ".rsrc", 5);
    put32(out, sec_off + 8u,  rsrc_vsize);
    put32(out, sec_off + 12u, RSRC_RVA);
    put32(out, sec_off + 16u, rsrc_raw_size);
    put32(out, sec_off + 20u, RSRC_RAW_OFF);
    put32(out, sec_off + 36u, 0x40000040u);

    memcpy(out + RSRC_RAW_OFF, rsrc, rsrc_pos);
    return total_size;
}

static int write_exact_file(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL);
    CloseHandle(h);
    return ok && written == len;
}

static int g_val_calls = 0;
static BOOL WINAPI cb_count_states(LPCWSTR sqlstate) {
    if (!sqlstate) return FALSE;
    g_val_calls++;
    return TRUE;
}

typedef struct _PeerPostCtx {
    fn_PostODBCError pPostODBCError;
    SQLHANDLE        handle;
    HANDLE           started_ev;
    HANDLE           done_ev;
} PeerPostCtx;

static DWORD WINAPI peer_post_thread(LPVOID arg) {
    PeerPostCtx *ctx = (PeerPostCtx *)arg;
    SetEvent(ctx->started_ev);
    ctx->pPostODBCError(0x0881u, ctx->handle, 0x0194u, 0xFFFFu);
    SetEvent(ctx->done_ev);
    return 0;
}

static SQLINTEGER get_diag_number(
    __typeof__(&SQLGetDiagFieldW) pGetDiagFieldW,
    SQLSMALLINT htype,
    SQLHANDLE h
) {
    SQLINTEGER n = -99;
    if (pGetDiagFieldW(htype, h, 0, SQL_DIAG_NUMBER, &n, 0, NULL) != SQL_SUCCESS) {
        return -100;
    }
    return n;
}

int main(void) {
    HMODULE k32  = GetModuleHandleW(L"kernel32.dll");
    HMODULE odbc = LoadLibraryW(L"odbc32.dll");
    CHECK(k32 != NULL && odbc != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(odbc));

    GET(odbc, fn_PostODBCComponentError, PostODBCComponentError);
    GET(odbc, fn_PostODBCError, PostODBCError);
    GET(odbc, fn_LockHandle, LockHandle);
    GET(odbc, fn_SearchStatusCode, SearchStatusCode);
    GET(odbc, fn_VFreeErrors, VFreeErrors);
    GET(odbc, fn_ValidateErrorQueue, ValidateErrorQueue);

    CHECK((void *)pPostODBCComponentError != (void *)pPostODBCError);

    /* Both exports are named-only in Wine 12; must not alias #89/#90/#93/#94. */
    const WORD check_ords[4] = { 89u, 90u, 93u, 94u };
    for (size_t i = 0; i < 4; i++) {
        FARPROC fp = GetProcAddress(odbc, MAKEINTRESOURCEA(check_ords[i]));
        CHECK((void *)fp != (void *)pPostODBCComponentError);
        CHECK((void *)fp != (void *)pPostODBCError);
    }

    __typeof__(&SQLAllocHandle)    pAllocHandle   = (void *)GetProcAddress(odbc, "SQLAllocHandle");
    __typeof__(&SQLFreeHandle)     pFreeHandle    = (void *)GetProcAddress(odbc, "SQLFreeHandle");
    __typeof__(&SQLSetEnvAttr)     pSetEnvAttr    = (void *)GetProcAddress(odbc, "SQLSetEnvAttr");
    __typeof__(&SQLDriverConnectW) pDriverConnW   = (void *)GetProcAddress(odbc, "SQLDriverConnectW");
    __typeof__(&SQLDisconnect)     pDisconnect    = (void *)GetProcAddress(odbc, "SQLDisconnect");
    __typeof__(&SQLGetDiagRecA)    pGetDiagRecA   = (void *)GetProcAddress(odbc, "SQLGetDiagRecA");
    __typeof__(&SQLGetDiagRecW)    pGetDiagRecW   = (void *)GetProcAddress(odbc, "SQLGetDiagRecW");
    __typeof__(&SQLGetDiagFieldW)  pGetDiagFieldW = (void *)GetProcAddress(odbc, "SQLGetDiagFieldW");
    __typeof__(&SQLErrorW)         pErrorW        = (void *)GetProcAddress(odbc, "SQLErrorW");
    CHECK(pAllocHandle && pFreeHandle && pSetEnvAttr && pDriverConnW && pDisconnect);
    CHECK(pGetDiagRecA && pGetDiagRecW && pGetDiagFieldW && pErrorW);

    /* Stage path inside guest %SystemRoot%\System32\odbcint.dll, backing up any existing file. */
    WCHAR sys_dir[MAX_PATH] = {0};
    DWORD sys_len = GetSystemDirectoryW(sys_dir, MAX_PATH);
    CHECK(sys_len > 0 && sys_len < MAX_PATH - 32);
    CreateDirectoryW(L"C:\\Windows", NULL);
    CreateDirectoryW(sys_dir, NULL);

    WCHAR odbcint_path[MAX_PATH] = {0};
    WCHAR backup_path[MAX_PATH]  = {0};
    swprintf(odbcint_path, MAX_PATH, L"%ls\\odbcint.dll", sys_dir);
    swprintf(backup_path,  MAX_PATH, L"%ls\\odbcint_msg187_bak.dll", sys_dir);
    BOOL had_existing = (GetFileAttributesW(odbcint_path) != INVALID_FILE_ATTRIBUTES);
    if (had_existing) {
        DeleteFileW(backup_path);
        CHECK(MoveFileW(odbcint_path, backup_path));
    }

    /* Allocate ODBC 3.x full stack (ENV, DBC, live SQLite STMT, DESC). */
    SQLHENV  env3  = NULL;
    SQLHDBC  dbc3  = NULL;
    SQLHSTMT stmt3 = NULL;
    SQLHDESC desc3 = NULL;
    SQLWCHAR conn_in[] = L"DRIVER={SQLite3 ODBC Driver};DATABASE=:memory:;";
    CHECK(pAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &env3) == SQL_SUCCESS);
    CHECK(pSetEnvAttr(env3, SQL_ATTR_ODBC_VERSION, (SQLPOINTER)SQL_OV_ODBC3, 0) == SQL_SUCCESS);
    CHECK(pAllocHandle(SQL_HANDLE_DBC, env3, &dbc3) == SQL_SUCCESS);
    CHECK(pDriverConnW(dbc3, NULL, conn_in, SQL_NTS, NULL, 0, NULL, SQL_DRIVER_NOPROMPT) == SQL_SUCCESS);
    CHECK(pAllocHandle(SQL_HANDLE_STMT, dbc3, &stmt3) == SQL_SUCCESS);
    CHECK(pAllocHandle(SQL_HANDLE_DESC, dbc3, &desc3) == SQL_SUCCESS);

    /* --------------------------------------------------------------------- */
    /* 1. Negative / invalid-data tests: zero fabricated fallback strings    */
    /* --------------------------------------------------------------------- */
    SetLastError(0x18701234u);
    pPostODBCError(0x0300u, stmt3, 0x0194u, 0xFFFFu);
    CHECK(get_diag_number(pGetDiagFieldW, SQL_HANDLE_STMT, stmt3) == 0);
    CHECK(GetLastError() == 0x18701234u);

    const BYTE garbage[] = "not a PE resource dll";
    CHECK(write_exact_file(odbcint_path, garbage, (DWORD)sizeof(garbage)));
    pPostODBCError(0x0300u, stmt3, 0x0194u, 0xFFFFu);
    CHECK(get_diag_number(pGetDiagFieldW, SQL_HANDLE_STMT, stmt3) == 0);

    static wchar_t long_prefix[301];
    static wchar_t long_body[301];
    for (int i = 0; i < 300; i++) {
        long_prefix[i] = L'P';
        long_body[i]   = L'B';
    }
    long_prefix[300] = 0;
    long_body[300]   = 0;

    const ResStr pe64_entries[] = {
        { 0x0300u, L"[SynthCursor] " },
        { 0x0880u, L"[SynthDM] " },
        { 0x0881u, L"[SynthAsync] " },
        { 0x0194u, L"Cursor sequence fault" },
        { 0x0195u, L"S1010" },
        { 0x0196u, L"HY010" },
        { 0x019Cu, L"Warning default body" },
        { 0x019Du, L"01004" },
        { 0x019Eu, L"01004" },
        { 0x0202u, L"BAD" },           /* invalid SQLSTATE: 3 chars */
        { 0x0206u, L"HY!10" },         /* invalid SQLSTATE: punctuation */
        { 0x0212u, L"HY099" },         /* valid SQLSTATE, missing msg IDs */
        { 0x0244u, L"Explicit override body" },
        { 0x0400u, long_prefix },
        { 0x0410u, long_body },
        { 0x0411u, L"S1090" },
        { 0x0412u, L"HY090" },
    };

    static BYTE pe_buf[32768];
    size_t pe64_len = build_synthetic_odbcint_pe(
        1, 0x0409u, pe64_entries, sizeof(pe64_entries) / sizeof(pe64_entries[0]),
        pe_buf, sizeof(pe_buf)
    );
    CHECK(pe64_len > 0x240u);

    /* Truncated PE rejected cleanly. */
    CHECK(write_exact_file(odbcint_path, pe_buf, 0x240u));
    pPostODBCError(0x0300u, stmt3, 0x0194u, 0xFFFFu);
    CHECK(get_diag_number(pGetDiagFieldW, SQL_HANDLE_STMT, stmt3) == 0);

    /* Corrupt PE signature rejected cleanly. */
    pe_buf[0x40] = 'X';
    CHECK(write_exact_file(odbcint_path, pe_buf, (DWORD)pe64_len));
    pPostODBCError(0x0300u, stmt3, 0x0194u, 0xFFFFu);
    CHECK(get_diag_number(pGetDiagFieldW, SQL_HANDLE_STMT, stmt3) == 0);
    pe_buf[0x40] = 'P';

    /* Write valid PE32+ fixture and verify negative ID/param/guard-page checks. */
    CHECK(write_exact_file(odbcint_path, pe_buf, (DWORD)pe64_len));

    /* Missing SQLSTATE ID, malformed SQLSTATEs, missing component+msg, negative 0x8000 ID. */
    SetLastError(0x18701234u);
    pPostODBCError(0x0300u, stmt3, 0x0500u, 0x0194u);
    pPostODBCError(0x0300u, stmt3, 0x0200u, 0x0194u);
    pPostODBCError(0x0300u, stmt3, 0x0204u, 0x0194u);
    pPostODBCError(0x0998u, stmt3, 0x0210u, 0x0999u);
    pPostODBCError(0x0300u, stmt3, 0x8000u, 0x0194u);
    CHECK(get_diag_number(pGetDiagFieldW, SQL_HANDLE_STMT, stmt3) == 0);

    /* NULL params, bad cbSize, NULL/bogus handle, PAGE_NOACCESS / straddling params. */
    pPostODBCComponentError(NULL);
    const ULONG bad_cbs[4] = { 0u, 0x20u, 0x27u, 0x40u };
    for (size_t i = 0; i < 4; i++) {
        POST_ODBC_COMPONENT_ERROR_PARAMS bad;
        memset(&bad, 0, sizeof(bad));
        bad.cbSize      = bad_cbs[i];
        bad.hHandle     = stmt3;
        bad.idComponent = 0x0300u;
        bad.wStateId    = 0x0194u;
        bad.wMsgId      = 0xFFFFu;
        pPostODBCComponentError(&bad);
    }
    pPostODBCError(0x0300u, NULL, 0x0194u, 0xFFFFu);
    pPostODBCError(0x0300u, (SQLHANDLE)(uintptr_t)0xDEADBEEFu, 0x0194u, 0xFFFFu);
    CHECK(GetLastError() == 0x18701234u);

    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    SetLastError(0x18701234u);
    pPostODBCComponentError((const POST_ODBC_COMPONENT_ERROR_PARAMS *)(void *)guard);
    pPostODBCComponentError((const POST_ODBC_COMPONENT_ERROR_PARAMS *)(void *)(guard - 16));
    CHECK(GetLastError() == 0x18701234u);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    CHECK(get_diag_number(pGetDiagFieldW, SQL_HANDLE_STMT, stmt3) == 0);

    /* --------------------------------------------------------------------- */
    /* 2. Positive ODBC 3.x tests: PostODBCError + unaligned ComponentError  */
    /* --------------------------------------------------------------------- */
    pPostODBCError(0x0300u, stmt3, 0x0194u, 0xFFFFu);

    POST_ODBC_COMPONENT_ERROR_PARAMS comp_p;
    memset(&comp_p, 0, sizeof(comp_p));
    comp_p.cbSize      = sizeof(comp_p);
    comp_p.hHandle     = stmt3;
    comp_p.idComponent = 0x0881u;
    comp_p.wStateId    = 0x019Cu;
    comp_p.wMsgId      = 0x0244u;
    comp_p.rowNumber   = 19;
    comp_p.colNumber   = 4;
    BYTE raw_comp[sizeof(comp_p) + 4];
    memset(raw_comp, 0xAA, sizeof(raw_comp));
    memcpy(raw_comp + 1, &comp_p, sizeof(comp_p));
    pPostODBCComponentError((const POST_ODBC_COMPONENT_ERROR_PARAMS *)(void *)(raw_comp + 1));
    CHECK(raw_comp[0] == 0xAA);

    /* Message-only (missing component ID) + 511-WCHAR truncation (300 + 300 -> 511). */
    pPostODBCError(0x0777u, stmt3, 0x0194u, 0x0244u);
    pPostODBCError(0x0400u, stmt3, 0x0410u, 0xFFFFu);

    CHECK(get_diag_number(pGetDiagFieldW, SQL_HANDLE_STMT, stmt3) == 4);

    SQLWCHAR st_w[8] = {0};
    SQLWCHAR msg_w[600] = {0};
    SQLINTEGER nat = -1;
    SQLSMALLINT tlen = -1;
    SQLLEN row_num = 0;
    SQLINTEGER col_num = 0;
    SQLRETURN rc_hdr = 0;

    /* Record 1: PostODBCError (ODBC 3 -> HY010, native=0, row=-2, col=-2) */
    CHECK(pGetDiagRecW(SQL_HANDLE_STMT, stmt3, 1, st_w, &nat, msg_w, 600, &tlen) == SQL_SUCCESS);
    CHECK(wcscmp(st_w, L"HY010") == 0 && nat == 0);
    CHECK(wcscmp(msg_w, L"[SynthCursor] Cursor sequence fault") == 0);
    CHECK(pGetDiagFieldW(SQL_HANDLE_STMT, stmt3, 1, SQL_DIAG_ROW_NUMBER, &row_num, 0, NULL) == SQL_SUCCESS);
    CHECK(pGetDiagFieldW(SQL_HANDLE_STMT, stmt3, 1, SQL_DIAG_COLUMN_NUMBER, &col_num, 0, NULL) == SQL_SUCCESS);
    CHECK(pGetDiagFieldW(SQL_HANDLE_STMT, stmt3, 0, SQL_DIAG_RETURNCODE, &rc_hdr, 0, NULL) == SQL_SUCCESS);
    CHECK(row_num == SQL_ROW_NUMBER_UNKNOWN && col_num == SQL_COLUMN_NUMBER_UNKNOWN && rc_hdr == SQL_ERROR);

    /* Record 2: PostODBCComponentError via ANSI + row/col fields */
    SQLCHAR st_a[8] = {0};
    SQLCHAR msg_a[128] = {0};
    CHECK(pGetDiagRecA(SQL_HANDLE_STMT, stmt3, 2, st_a, &nat, msg_a, 128, &tlen) == SQL_SUCCESS);
    CHECK(strcmp((const char *)st_a, "01004") == 0 && nat == 0);
    CHECK(strcmp((const char *)msg_a, "[SynthAsync] Explicit override body") == 0);
    CHECK(pGetDiagFieldW(SQL_HANDLE_STMT, stmt3, 2, SQL_DIAG_ROW_NUMBER, &row_num, 0, NULL) == SQL_SUCCESS);
    CHECK(pGetDiagFieldW(SQL_HANDLE_STMT, stmt3, 2, SQL_DIAG_COLUMN_NUMBER, &col_num, 0, NULL) == SQL_SUCCESS);
    CHECK(row_num == 19 && col_num == 4);

    /* Record 3: missing component -> message body alone */
    CHECK(pGetDiagRecW(SQL_HANDLE_STMT, stmt3, 3, st_w, &nat, msg_w, 600, &tlen) == SQL_SUCCESS);
    CHECK(wcscmp(st_w, L"HY010") == 0 && wcscmp(msg_w, L"Explicit override body") == 0);

    /* Record 4: 511-WCHAR (0x200 - 1) combined buffer cap */
    CHECK(pGetDiagRecW(SQL_HANDLE_STMT, stmt3, 4, st_w, &nat, msg_w, 600, &tlen) == SQL_SUCCESS);
    CHECK(wcscmp(st_w, L"HY090") == 0 && tlen == 511 && wcslen(msg_w) == 511);
    CHECK(wcsncmp(msg_w, long_prefix, 300) == 0 && msg_w[300] == L'B' && msg_w[510] == L'B');

    /* SearchStatusCode + ValidateErrorQueue + SQLErrorW FIFO pop + VFreeErrors */
    CHECK(pSearchStatusCode(stmt3, L"hy010") == TRUE);
    CHECK(pSearchStatusCode(stmt3, L"01004") == TRUE);
    g_val_calls = 0;
    CHECK(pValidateErrorQueue(stmt3, cb_count_states) == TRUE && g_val_calls == 4);

    CHECK(pErrorW(NULL, NULL, stmt3, st_w, &nat, msg_w, 600, &tlen) == SQL_SUCCESS);
    CHECK(wcscmp(st_w, L"HY010") == 0);
    CHECK(get_diag_number(pGetDiagFieldW, SQL_HANDLE_STMT, stmt3) == 3);
    CHECK(pGetDiagFieldW(SQL_HANDLE_STMT, stmt3, 0, SQL_DIAG_RETURNCODE, &rc_hdr, 0, NULL) == SQL_SUCCESS);
    CHECK(rc_hdr == SQL_SUCCESS_WITH_INFO);
    pVFreeErrors(stmt3);
    CHECK(pGetDiagRecW(SQL_HANDLE_STMT, stmt3, 1, st_w, &nat, msg_w, 600, &tlen) == SQL_NO_DATA);

    /* ENV, DBC, and DESC handles directly under ODBC 3 */
    const struct { SQLSMALLINT ty; SQLHANDLE h; } other_handles[3] = {
        { SQL_HANDLE_ENV,  env3  },
        { SQL_HANDLE_DBC,  dbc3  },
        { SQL_HANDLE_DESC, desc3 },
    };
    for (size_t i = 0; i < 3; i++) {
        pPostODBCError(0x0880u, other_handles[i].h, 0x0194u, 0xFFFFu);
        CHECK(pGetDiagRecW(other_handles[i].ty, other_handles[i].h, 1, st_w, &nat, msg_w, 600, &tlen) == SQL_SUCCESS);
        CHECK(wcscmp(st_w, L"HY010") == 0 && nat == 0);
        CHECK(wcscmp(msg_w, L"[SynthDM] Cursor sequence fault") == 0);
    }

    /* --------------------------------------------------------------------- */
    /* 3. ODBC 2.x (wStateId + 1) vs ODBC 3.80 / default ENV (wStateId + 2)  */
    /* --------------------------------------------------------------------- */
    SQLHENV  env2  = NULL;
    SQLHDBC  dbc2  = NULL;
    SQLHSTMT stmt2 = NULL;
    SQLHDESC desc2 = NULL;
    CHECK(pAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &env2) == SQL_SUCCESS);
    CHECK(pSetEnvAttr(env2, SQL_ATTR_ODBC_VERSION, (SQLPOINTER)SQL_OV_ODBC2, 0) == SQL_SUCCESS);
    CHECK(pAllocHandle(SQL_HANDLE_DBC, env2, &dbc2) == SQL_SUCCESS);
    CHECK(pDriverConnW(dbc2, NULL, conn_in, SQL_NTS, NULL, 0, NULL, SQL_DRIVER_NOPROMPT) == SQL_SUCCESS);
    CHECK(pAllocHandle(SQL_HANDLE_STMT, dbc2, &stmt2) == SQL_SUCCESS);
    CHECK(pAllocHandle(SQL_HANDLE_DESC, dbc2, &desc2) == SQL_SUCCESS);

    const struct { SQLSMALLINT ty; SQLHANDLE h; } v2_handles[4] = {
        { SQL_HANDLE_ENV,  env2  },
        { SQL_HANDLE_DBC,  dbc2  },
        { SQL_HANDLE_STMT, stmt2 },
        { SQL_HANDLE_DESC, desc2 },
    };
    for (size_t i = 0; i < 4; i++) {
        pPostODBCError(0x0300u, v2_handles[i].h, 0x0194u, 0xFFFFu);
        CHECK(pGetDiagRecW(v2_handles[i].ty, v2_handles[i].h, 1, st_w, &nat, msg_w, 600, &tlen) == SQL_SUCCESS);
        CHECK(wcscmp(st_w, L"S1010") == 0);
        CHECK(wcscmp(msg_w, L"[SynthCursor] Cursor sequence fault") == 0);
    }

    SQLHENV env380 = NULL;
    CHECK(pAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &env380) == SQL_SUCCESS);
    CHECK(pSetEnvAttr(env380, SQL_ATTR_ODBC_VERSION, (SQLPOINTER)SQL_OV_ODBC3_80, 0) == SQL_SUCCESS);
    pPostODBCError(0x0300u, env380, 0x0194u, 0xFFFFu);
    CHECK(pGetDiagRecW(SQL_HANDLE_ENV, env380, 1, st_w, &nat, msg_w, 600, &tlen) == SQL_SUCCESS);
    CHECK(wcscmp(st_w, L"HY010") == 0);

    SQLHENV env0 = NULL;
    CHECK(pAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &env0) == SQL_SUCCESS);
    pPostODBCError(0x0300u, env0, 0x0194u, 0xFFFFu);
    CHECK(pGetDiagRecW(SQL_HANDLE_ENV, env0, 1, st_w, &nat, msg_w, 600, &tlen) == SQL_SUCCESS);
    CHECK(wcscmp(st_w, L"HY010") == 0);

    /* --------------------------------------------------------------------- */
    /* 4. PE32 (0x10B) dynamic swap + component-only message                 */
    /* --------------------------------------------------------------------- */
    const ResStr pe32_entries[] = {
        { 0x0310u, L"[PE32Comp]" },
        { 0x01A1u, L"S1T00" },
        { 0x01A2u, L"HYT00" },
    };
    size_t pe32_len = build_synthetic_odbcint_pe(
        0, 0x0000u, pe32_entries, sizeof(pe32_entries) / sizeof(pe32_entries[0]),
        pe_buf, sizeof(pe_buf)
    );
    CHECK(pe32_len > 0);
    CHECK(write_exact_file(odbcint_path, pe_buf, (DWORD)pe32_len));

    pVFreeErrors(stmt3);
    pPostODBCError(0x0310u, stmt3, 0x01A0u, 0x0777u);
    CHECK(pGetDiagRecW(SQL_HANDLE_STMT, stmt3, 1, st_w, &nat, msg_w, 600, &tlen) == SQL_SUCCESS);
    CHECK(wcscmp(st_w, L"HYT00") == 0 && wcscmp(msg_w, L"[PE32Comp]") == 0);

    /* Restore PE32+ fixture for lock concurrency test. */
    pe64_len = build_synthetic_odbcint_pe(
        1, 0x0409u, pe64_entries, sizeof(pe64_entries) / sizeof(pe64_entries[0]),
        pe_buf, sizeof(pe_buf)
    );
    CHECK(pe64_len > 0 && write_exact_file(odbcint_path, pe_buf, (DWORD)pe64_len));

    /* --------------------------------------------------------------------- */
    /* 5. LockHandle re-entrancy & cross-thread mutual exclusion             */
    /* --------------------------------------------------------------------- */
    pVFreeErrors(stmt3);
    pLockHandle(stmt3, SQL_HANDLE_STMT, TRUE);
    pPostODBCError(0x0881u, stmt3, 0x0194u, 0xFFFFu);
    CHECK(get_diag_number(pGetDiagFieldW, SQL_HANDLE_STMT, stmt3) == 1);

    PeerPostCtx pctx;
    memset(&pctx, 0, sizeof(pctx));
    pctx.pPostODBCError = pPostODBCError;
    pctx.handle         = stmt3;
    pctx.started_ev     = CreateEventW(NULL, TRUE, FALSE, NULL);
    pctx.done_ev        = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(pctx.started_ev && pctx.done_ev);

    HANDLE th = CreateThread(NULL, 0, peer_post_thread, &pctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(pctx.started_ev, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(pctx.done_ev, 40) == WAIT_TIMEOUT);
    CHECK(get_diag_number(pGetDiagFieldW, SQL_HANDLE_STMT, stmt3) == 1);

    pLockHandle(stmt3, SQL_HANDLE_STMT, FALSE);
    CHECK(WaitForSingleObject(pctx.done_ev, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    CloseHandle(th);
    CloseHandle(pctx.started_ev);
    CloseHandle(pctx.done_ev);
    CHECK(get_diag_number(pGetDiagFieldW, SQL_HANDLE_STMT, stmt3) == 2);

    /* Free all handles and verify freed handle is safely ignored. */
    CHECK(pFreeHandle(SQL_HANDLE_ENV, env0) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_ENV, env380) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_DESC, desc2) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_STMT, stmt2) == SQL_SUCCESS);
    CHECK(pDisconnect(dbc2) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_DBC, dbc2) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_ENV, env2) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_DESC, desc3) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_STMT, stmt3) == SQL_SUCCESS);
    pPostODBCError(0x0300u, stmt3, 0x0194u, 0xFFFFu);
    CHECK(pDisconnect(dbc3) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_DBC, dbc3) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_ENV, env3) == SQL_SUCCESS);

    /* Restore or remove synthetic System32\odbcint.dll. */
    DeleteFileW(odbcint_path);
    if (had_existing) {
        CHECK(MoveFileW(backup_path, odbcint_path));
    }

    CHECK(FreeLibrary(odbc));
    puts("PASS zero_msg187");
    return 0;
}
