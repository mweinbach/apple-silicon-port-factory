// Dynamic Win64 guest regression for apphelp.dll!SdbApphelpNotify (notify383.rs):
// Verified against retail Win10/11 x64 apphelp.dll (10.0.26100.712, RVA 0x44d60 ->
// SdbApphelpNotifyEx 0x44de0 -> SdbApphelpNotifyEx2 0x44e60 -> SdbpApphelpExeInfo 0x47084).
// Exercises actual guest-built binary SDBs registered via SdbRegisterDatabase:
// - Positive queries across severities (hardblock 2, minor 1, warning 4, silent 7,
//   omitted default 0), explicit/NULL/empty exe names, image types, and unaligned buffers
//   without obsolete x86 ETW or pcaui.exe dialog side effects.
// - Negative record queries inside a valid registered SDB (missing TAG_APPHELP,
//   missing TAG_EXE_ID, oversized TAG_EXE_ID, oversized TAG_APP_ID, TAG_DATABASE TAGID,
//   TAGID_NULL, out-of-bounds TAGID).
// - Negative database queries (unregistered GUID, corrupted on-disk SDB, deleted SDB,
//   and previously valid GUID after SdbUnregisterDatabase).
// - NULL and 0x4000 PAGE_NOACCESS guard-page straddles vs flush valid boundaries.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define GET(mod, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p##name != NULL)

typedef BOOL (WINAPI *SdbApphelpNotifyFn)(LPCWSTR, const GUID *, DWORD, WORD);
typedef BOOL (WINAPI *SdbRegisterDatabaseFn)(LPCWSTR, DWORD);
typedef BOOL (WINAPI *SdbUnregisterDatabaseFn)(const GUID *);

#define TAG_DATABASE         0x7001u
#define TAG_EXE              0x7007u
#define TAG_APPHELP          0x700Du
#define TAG_LINK             0x700Eu
#define TAG_STRINGTABLE      0x7801u
#define TAG_INDEXES          0x7802u
#define TAG_INDEX            0x7803u
#define TAG_INDEX_TAG        0x3802u
#define TAG_INDEX_KEY        0x3803u
#define TAG_PROBLEMSEVERITY  0x4010u
#define TAG_HTMLHELPID       0x4015u
#define TAG_FLAGS            0x4017u
#define TAG_FW_LINK_ID       0x4056u
#define TAG_KB_ARTICLE_ID    0x4057u
#define TAG_EXITCODE         0x405Cu
#define TAG_NAME             0x6001u
#define TAG_VENDOR           0x6005u
#define TAG_APP_NAME         0x6006u
#define TAG_APPHELP_DETAILS  0x6018u
#define TAG_LINK_URL         0x6019u
#define TAG_APPHELP_TITLE    0x601Bu
#define TAG_APPHELP_CONTACT  0x601Cu
#define TAG_APPHELP_PACKAGE  0x6033u
#define TAG_STRINGTABLE_ITEM 0x8801u
#define TAG_EXE_ID           0x9004u
#define TAG_DATABASE_ID      0x9007u
#define TAG_APP_ID           0x9011u
#define TAG_INDEX_BITS       0x9801u

typedef struct {
    BYTE  *buf;
    size_t len;
    size_t cap;
} SdbWriter;

static void w_bytes(SdbWriter *w, const void *p, size_t n) {
    if (w->len + n > w->cap) {
        fprintf(stderr, "FAIL: SdbWriter overflow\n");
        ExitProcess(1);
    }
    if (n > 0) {
        memcpy(w->buf + w->len, p, n);
        w->len += n;
    }
}

static void w_u16(SdbWriter *w, WORD v) { w_bytes(w, &v, 2); }
static void w_u32(SdbWriter *w, DWORD v) { w_bytes(w, &v, 4); }
static void w_dw(SdbWriter *w, WORD tag, DWORD v) { w_u16(w, tag); w_u32(w, v); }
static void w_wd(SdbWriter *w, WORD tag, WORD v) { w_u16(w, tag); w_u16(w, v); }

static void w_bin(SdbWriter *w, WORD tag, const void *data, size_t n) {
    w_u16(w, tag);
    w_u32(w, (DWORD)n);
    w_bytes(w, data, n);
}

static DWORD w_list(SdbWriter *w, WORD tag, const void *body, size_t body_len) {
    DWORD off = (DWORD)w->len;
    w_u16(w, tag);
    w_u32(w, (DWORD)body_len);
    w_bytes(w, body, body_len);
    return off;
}

static DWORD add_st(SdbWriter *st, const WCHAR *s) {
    DWORD rel = (DWORD)(st->len + 6u);
    DWORD bytes = (DWORD)((wcslen(s) + 1u) * sizeof(WCHAR));
    w_u16(st, TAG_STRINGTABLE_ITEM);
    w_u32(st, bytes);
    w_bytes(st, s, bytes);
    return rel;
}

typedef struct {
    DWORD ti_db;
    DWORD ti_hardblock;
    DWORD ti_minor;
    DWORD ti_warn;
    DWORD ti_silent;
    DWORD ti_default_sev;
    DWORD ti_no_apphelp;
    DWORD ti_no_exe_id;
    DWORD ti_bad_exe_id;
    DWORD ti_bad_app_id;
} BuiltTagIds;

static size_t build_multi_record_sdb(
    BYTE *out,
    size_t cap,
    const GUID *db_guid,
    BuiltTagIds *ids
) {
    BYTE st_mem[2048];
    BYTE exe_mem[512];
    BYTE ah_hard_mem[256];
    BYTE ah_minor_mem[128];
    BYTE ah_warn_mem[64];
    BYTE ah_silent_mem[64];
    BYTE ah_def_mem[64];
    BYTE det1_mem[512];
    BYTE det2_mem[256];
    BYTE lnk_mem[256];
    BYTE db_mem[4096];
    BYTE idx_mem[128];
    BYTE idx_all_mem[192];
    BYTE idx_wrap_mem[256];

    SdbWriter st = { st_mem, 0, sizeof(st_mem) };
    SdbWriter ah_hard = { ah_hard_mem, 0, sizeof(ah_hard_mem) };
    SdbWriter ah_minor = { ah_minor_mem, 0, sizeof(ah_minor_mem) };
    SdbWriter ah_warn = { ah_warn_mem, 0, sizeof(ah_warn_mem) };
    SdbWriter ah_silent = { ah_silent_mem, 0, sizeof(ah_silent_mem) };
    SdbWriter ah_def = { ah_def_mem, 0, sizeof(ah_def_mem) };
    SdbWriter det1 = { det1_mem, 0, sizeof(det1_mem) };
    SdbWriter det2 = { det2_mem, 0, sizeof(det2_mem) };
    SdbWriter lnk = { lnk_mem, 0, sizeof(lnk_mem) };
    SdbWriter db = { db_mem, 0, sizeof(db_mem) };
    SdbWriter idx = { idx_mem, 0, sizeof(idx_mem) };
    SdbWriter idx_all = { idx_all_mem, 0, sizeof(idx_all_mem) };
    SdbWriter idx_wrap = { idx_wrap_mem, 0, sizeof(idx_wrap_mem) };
    SdbWriter file = { out, 0, cap };

    const GUID exe_guid_1 = {
        0x38320001u, 0xAAAAu, 0xBBBBu, {0xCC, 0xCC, 0xDD, 0xDD, 0xEE, 0xEE, 0x00, 0x01}
    };
    const GUID exe_guid_2 = {
        0x38320002u, 0xAAAAu, 0xBBBBu, {0xCC, 0xCC, 0xDD, 0xDD, 0xEE, 0xEE, 0x00, 0x02}
    };
    const GUID app_guid_ok = {
        0x38320009u, 0x1234u, 0x5678u, {0x9A, 0xBC, 0xDE, 0xF0, 0x11, 0x22, 0x33, 0x44}
    };
    BYTE oversized_guid[20];
    memset(oversized_guid, 0xCD, sizeof(oversized_guid));

    DWORD r_dbname = add_st(&st, L"Notify383GuestDB");
    DWORD r_exename = add_st(&st, L"notify383_app.exe");
    DWORD r_app = add_st(&st, L"Notify383 App");
    DWORD r_vendor = add_st(&st, L"Notify383 Vendor");
    DWORD r_title1 = add_st(&st, L"Hardblock Title");
    DWORD r_contact1 = add_st(&st, L"Vendor Contact");
    DWORD r_details1 = add_st(&st, L"Hardblock compatibility details");
    DWORD r_url1 = add_st(&st, L"https://example.invalid/notify383");
    DWORD r_pkg1 = add_st(&st, L"Notify383Package");
    DWORD r_title2 = add_st(&st, L"Minor Issue Title");
    DWORD r_details2 = add_st(&st, L"Minor compatibility guidance");

    w_dw(&ah_hard, TAG_HTMLHELPID, 3831u);
    w_dw(&ah_hard, TAG_PROBLEMSEVERITY, 2u);
    w_dw(&ah_hard, TAG_FLAGS, 1u);
    w_dw(&ah_hard, TAG_FW_LINK_ID, 4455u);
    w_dw(&ah_hard, TAG_KB_ARTICLE_ID, 99887u);
    w_dw(&ah_hard, TAG_EXITCODE, 0x77u);
    w_dw(&ah_hard, TAG_APPHELP_PACKAGE, r_pkg1);

    w_dw(&ah_minor, TAG_HTMLHELPID, 3832u);
    w_dw(&ah_minor, TAG_PROBLEMSEVERITY, 1u);
    w_dw(&ah_minor, TAG_FLAGS, 1u);

    w_dw(&ah_warn, TAG_PROBLEMSEVERITY, 4u);
    w_dw(&ah_silent, TAG_PROBLEMSEVERITY, 7u);
    w_dw(&ah_def, TAG_FLAGS, 1u);

    w_dw(&db, TAG_NAME, r_dbname);
    w_bin(&db, TAG_DATABASE_ID, db_guid, sizeof(GUID));

    /* 1. Valid hardblock (severity 2) with TAG_EXE_ID + TAG_APP_ID + full details. */
    SdbWriter exe = { exe_mem, 0, sizeof(exe_mem) };
    w_dw(&exe, TAG_NAME, r_exename);
    w_dw(&exe, TAG_APP_NAME, r_app);
    w_dw(&exe, TAG_VENDOR, r_vendor);
    w_bin(&exe, TAG_EXE_ID, &exe_guid_1, sizeof(GUID));
    w_bin(&exe, TAG_APP_ID, &app_guid_ok, sizeof(GUID));
    w_list(&exe, TAG_APPHELP, ah_hard.buf, ah_hard.len);
    DWORD rel_hardblock = w_list(&db, TAG_EXE, exe.buf, exe.len);

    /* 2. Valid minor (severity 1). */
    exe.len = 0;
    w_dw(&exe, TAG_NAME, r_exename);
    w_dw(&exe, TAG_APP_NAME, r_app);
    w_dw(&exe, TAG_VENDOR, r_vendor);
    w_bin(&exe, TAG_EXE_ID, &exe_guid_2, sizeof(GUID));
    w_list(&exe, TAG_APPHELP, ah_minor.buf, ah_minor.len);
    DWORD rel_minor = w_list(&db, TAG_EXE, exe.buf, exe.len);

    /* 3. Valid warning (severity 4). */
    exe.len = 0;
    w_dw(&exe, TAG_NAME, r_exename);
    w_bin(&exe, TAG_EXE_ID, &exe_guid_2, sizeof(GUID));
    w_list(&exe, TAG_APPHELP, ah_warn.buf, ah_warn.len);
    DWORD rel_warn = w_list(&db, TAG_EXE, exe.buf, exe.len);

    /* 4. Valid silent/no-UI (severity 7). */
    exe.len = 0;
    w_dw(&exe, TAG_NAME, r_exename);
    w_bin(&exe, TAG_EXE_ID, &exe_guid_2, sizeof(GUID));
    w_list(&exe, TAG_APPHELP, ah_silent.buf, ah_silent.len);
    DWORD rel_silent = w_list(&db, TAG_EXE, exe.buf, exe.len);

    /* 5. Valid default severity (TAG_PROBLEMSEVERITY omitted -> 0, no details index). */
    exe.len = 0;
    w_dw(&exe, TAG_NAME, r_exename);
    w_bin(&exe, TAG_EXE_ID, &exe_guid_2, sizeof(GUID));
    w_list(&exe, TAG_APPHELP, ah_def.buf, ah_def.len);
    DWORD rel_default_sev = w_list(&db, TAG_EXE, exe.buf, exe.len);

    /* 6. Invalid: TAG_EXE without TAG_APPHELP child. */
    exe.len = 0;
    w_dw(&exe, TAG_NAME, r_exename);
    w_bin(&exe, TAG_EXE_ID, &exe_guid_1, sizeof(GUID));
    DWORD rel_no_apphelp = w_list(&db, TAG_EXE, exe.buf, exe.len);

    /* 7. Invalid: TAG_EXE with TAG_APPHELP but missing TAG_EXE_ID. */
    exe.len = 0;
    w_dw(&exe, TAG_NAME, r_exename);
    w_list(&exe, TAG_APPHELP, ah_hard.buf, ah_hard.len);
    DWORD rel_no_exe_id = w_list(&db, TAG_EXE, exe.buf, exe.len);

    /* 8. Invalid: TAG_EXE with oversized (20-byte) TAG_EXE_ID. */
    exe.len = 0;
    w_dw(&exe, TAG_NAME, r_exename);
    w_bin(&exe, TAG_EXE_ID, oversized_guid, sizeof(oversized_guid));
    w_list(&exe, TAG_APPHELP, ah_hard.buf, ah_hard.len);
    DWORD rel_bad_exe_id = w_list(&db, TAG_EXE, exe.buf, exe.len);

    /* 9. Invalid: TAG_EXE with valid TAG_EXE_ID but oversized (20-byte) TAG_APP_ID. */
    exe.len = 0;
    w_dw(&exe, TAG_NAME, r_exename);
    w_bin(&exe, TAG_EXE_ID, &exe_guid_1, sizeof(GUID));
    w_bin(&exe, TAG_APP_ID, oversized_guid, sizeof(oversized_guid));
    w_list(&exe, TAG_APPHELP, ah_minor.buf, ah_minor.len);
    DWORD rel_bad_app_id = w_list(&db, TAG_EXE, exe.buf, exe.len);

    /* Two custom display details records under TAG_DATABASE. */
    w_dw(&det1, TAG_HTMLHELPID, 3831u);
    w_dw(&det1, TAG_APPHELP_TITLE, r_title1);
    w_dw(&det1, TAG_APPHELP_CONTACT, r_contact1);
    w_dw(&det1, TAG_APPHELP_DETAILS, r_details1);
    w_dw(&lnk, TAG_LINK_URL, r_url1);
    w_list(&det1, TAG_LINK, lnk.buf, lnk.len);
    DWORD rel_det1 = w_list(&db, TAG_APPHELP, det1.buf, det1.len);

    w_dw(&det2, TAG_HTMLHELPID, 3832u);
    w_dw(&det2, TAG_APPHELP_TITLE, r_title2);
    w_dw(&det2, TAG_APPHELP_DETAILS, r_details2);
    DWORD rel_det2 = w_list(&db, TAG_APPHELP, det2.buf, det2.len);

    /* Index size for 2 entries:
       TAG_INDEXES(6) + TAG_INDEX(6) + TAG_INDEX_TAG(4) +
       TAG_INDEX_KEY(4) + TAG_INDEX_BITS(6 + 24) = 50 bytes. */
    const DWORD idx_total = 50u;
    DWORD db_abs = 12u + idx_total;
    DWORD det1_abs = db_abs + 6u + rel_det1;
    DWORD det2_abs = db_abs + 6u + rel_det2;

    BYTE bits[24];
    ULONGLONG k1 = 3831ull;
    ULONGLONG k2 = 3832ull;
    memcpy(bits + 0, &k1, 8);
    memcpy(bits + 8, &det1_abs, 4);
    memcpy(bits + 12, &k2, 8);
    memcpy(bits + 20, &det2_abs, 4);
    w_wd(&idx, TAG_INDEX_TAG, TAG_APPHELP);
    w_wd(&idx, TAG_INDEX_KEY, TAG_HTMLHELPID);
    w_bin(&idx, TAG_INDEX_BITS, bits, sizeof(bits));
    w_list(&idx_all, TAG_INDEX, idx.buf, idx.len);
    w_list(&idx_wrap, TAG_INDEXES, idx_all.buf, idx_all.len);

    w_u32(&file, 2u);
    w_u32(&file, 1u);
    w_bytes(&file, "sdbf", 4);
    w_bytes(&file, idx_wrap.buf, idx_wrap.len);
    w_list(&file, TAG_DATABASE, db.buf, db.len);
    w_list(&file, TAG_STRINGTABLE, st.buf, st.len);

    ids->ti_db = db_abs;
    ids->ti_hardblock = db_abs + 6u + rel_hardblock;
    ids->ti_minor = db_abs + 6u + rel_minor;
    ids->ti_warn = db_abs + 6u + rel_warn;
    ids->ti_silent = db_abs + 6u + rel_silent;
    ids->ti_default_sev = db_abs + 6u + rel_default_sev;
    ids->ti_no_apphelp = db_abs + 6u + rel_no_apphelp;
    ids->ti_no_exe_id = db_abs + 6u + rel_no_exe_id;
    ids->ti_bad_exe_id = db_abs + 6u + rel_bad_exe_id;
    ids->ti_bad_app_id = db_abs + 6u + rel_bad_app_id;

    return file.len;
}

static BOOL write_file_bytes(const WCHAR *path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

int main(void) {
    HMODULE app = LoadLibraryW(L"apphelp.dll");
    CHECK(app != NULL);
    GET(app, SdbApphelpNotifyFn, SdbApphelpNotify);
    GET(app, SdbRegisterDatabaseFn, SdbRegisterDatabase);
    GET(app, SdbUnregisterDatabaseFn, SdbUnregisterDatabase);

    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 80);
    while (tlen > 0 && (temp_dir[tlen - 1] == L'\\' || temp_dir[tlen - 1] == L'/')) {
        temp_dir[--tlen] = L'\0';
    }

    DWORD pid = GetCurrentProcessId();
    WCHAR work_dir[MAX_PATH];
    WCHAR sdb_main_path[MAX_PATH];
    WCHAR sdb_mut_path[MAX_PATH];
    swprintf(work_dir, MAX_PATH, L"%ls\\notify383_%lu", temp_dir, (unsigned long)pid);
    swprintf(sdb_main_path, MAX_PATH, L"%ls\\main383.sdb", work_dir);
    swprintf(sdb_mut_path, MAX_PATH, L"%ls\\mut383.sdb", work_dir);
    CreateDirectoryW(work_dir, NULL);

    const GUID db_main_guid = {
        0x38310001u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x55, 0x55, 0x66, 0x66}
    };
    const GUID db_mut_guid = {
        0x38310002u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x55, 0x55, 0x66, 0x66}
    };
    const GUID db_unknown_guid = {
        0x3831FFFFu, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x55, 0x55, 0x66, 0x66}
    };

    BYTE sdb_buf[8192];
    BuiltTagIds main_ids;
    BuiltTagIds mut_ids;

    size_t main_len = build_multi_record_sdb(sdb_buf, sizeof(sdb_buf), &db_main_guid, &main_ids);
    CHECK(write_file_bytes(sdb_main_path, sdb_buf, (DWORD)main_len));

    size_t mut_len = build_multi_record_sdb(sdb_buf, sizeof(sdb_buf), &db_mut_guid, &mut_ids);
    CHECK(write_file_bytes(sdb_mut_path, sdb_buf, (DWORD)mut_len));

    CHECK(pSdbRegisterDatabase(sdb_main_path, 0) == TRUE);
    CHECK(pSdbRegisterDatabase(sdb_mut_path, 0) == TRUE);

    /* ------------------------------------------------------------------ */
    /* 1. Positive queries: valid registered DB across severities/records */
    /* ------------------------------------------------------------------ */
    const WCHAR *exe_path = L"C:\\Apps\\Notify383\\notify383_app.exe";
    CHECK(pSdbApphelpNotify(exe_path, &db_main_guid, main_ids.ti_hardblock, 0x8664u) == TRUE);
    CHECK(pSdbApphelpNotify(NULL, &db_main_guid, main_ids.ti_minor, 0u) == TRUE);
    CHECK(pSdbApphelpNotify(exe_path, &db_main_guid, main_ids.ti_warn, 0x014Cu) == TRUE);
    CHECK(pSdbApphelpNotify(exe_path, &db_main_guid, main_ids.ti_silent, 0x8664u) == TRUE);
    CHECK(pSdbApphelpNotify(L"", &db_main_guid, main_ids.ti_default_sev, 0u) == TRUE);

    /* Unaligned pGuidDB and unaligned pszExeName must succeed safely. */
    BYTE guid_raw[20];
    memset(guid_raw, 0xA5, sizeof(guid_raw));
    memcpy(guid_raw + 1, &db_main_guid, sizeof(GUID));

    BYTE exe_raw[128];
    memset(exe_raw, 0x5A, sizeof(exe_raw));
    size_t exe_bytes = (wcslen(exe_path) + 1u) * sizeof(WCHAR);
    memcpy(exe_raw + 1, exe_path, exe_bytes);
    CHECK(pSdbApphelpNotify(
              (LPCWSTR)(const void *)(exe_raw + 1),
              (const GUID *)(const void *)(guid_raw + 1),
              main_ids.ti_hardblock,
              0x8664u) == TRUE);
    CHECK(guid_raw[0] == 0xA5 && guid_raw[1 + sizeof(GUID)] == 0xA5);

    /* ------------------------------------------------------------------ */
    /* 2. Negative queries: invalid/malformed records in valid SDB        */
    /* ------------------------------------------------------------------ */
    CHECK(pSdbApphelpNotify(exe_path, &db_main_guid, main_ids.ti_no_apphelp, 0u) == FALSE);
    CHECK(pSdbApphelpNotify(exe_path, &db_main_guid, main_ids.ti_no_exe_id, 0u) == FALSE);
    CHECK(pSdbApphelpNotify(exe_path, &db_main_guid, main_ids.ti_bad_exe_id, 0u) == FALSE);
    CHECK(pSdbApphelpNotify(exe_path, &db_main_guid, main_ids.ti_bad_app_id, 0u) == FALSE);
    CHECK(pSdbApphelpNotify(exe_path, &db_main_guid, main_ids.ti_db, 0u) == FALSE);
    CHECK(pSdbApphelpNotify(exe_path, &db_main_guid, 0u, 0u) == FALSE);
    CHECK(pSdbApphelpNotify(exe_path, &db_main_guid, 0x000FFFF0u, 0u) == FALSE);

    /* ------------------------------------------------------------------ */
    /* 3. Negative queries: unregistered, corrupted, and deleted SDB      */
    /* ------------------------------------------------------------------ */
    CHECK(pSdbApphelpNotify(exe_path, &db_unknown_guid, main_ids.ti_hardblock, 0u) == FALSE);

    /* Second DB succeeds while intact, then fails when corrupted or deleted. */
    CHECK(pSdbApphelpNotify(exe_path, &db_mut_guid, mut_ids.ti_hardblock, 0x8664u) == TRUE);
    static const char bogus_sdb[] = "NOT_A_VALID_SDBF_DATABASE";
    CHECK(write_file_bytes(sdb_mut_path, bogus_sdb, (DWORD)(sizeof(bogus_sdb) - 1u)));
    CHECK(pSdbApphelpNotify(exe_path, &db_mut_guid, mut_ids.ti_hardblock, 0x8664u) == FALSE);
    CHECK(DeleteFileW(sdb_mut_path));
    CHECK(pSdbApphelpNotify(exe_path, &db_mut_guid, mut_ids.ti_hardblock, 0x8664u) == FALSE);

    /* ------------------------------------------------------------------ */
    /* 4. Pointer safety: NULL and 0x4000 PAGE_NOACCESS guard boundaries  */
    /* ------------------------------------------------------------------ */
    BYTE *guard = (BYTE *)VirtualAlloc(NULL, 0x8000u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard != NULL);
    memcpy(guard + 0x4000u - sizeof(GUID), &db_main_guid, sizeof(GUID));
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard + 0x4000u, 0x4000u, PAGE_NOACCESS, &old_prot));

    CHECK(pSdbApphelpNotify(exe_path, NULL, main_ids.ti_hardblock, 0u) == FALSE);
    CHECK(pSdbApphelpNotify(
              exe_path,
              (const GUID *)(const void *)(guard + 0x4000u - 8u),
              main_ids.ti_hardblock,
              0u) == FALSE);
    CHECK(pSdbApphelpNotify(
              exe_path,
              (const GUID *)(const void *)(guard + 0x4000u),
              main_ids.ti_hardblock,
              0u) == FALSE);
    /* Flush valid GUID immediately before guard page succeeds. */
    CHECK(pSdbApphelpNotify(
              NULL,
              (const GUID *)(const void *)(guard + 0x4000u - sizeof(GUID)),
              main_ids.ti_hardblock,
              0u) == TRUE);

    /* Non-NUL-terminated pszExeName straddling guard page and fully inaccessible fail. */
    WCHAR non_nul[2] = { L'X', L'Y' };
    memcpy(guard + 0x4000u - 4u, non_nul, sizeof(non_nul));
    CHECK(pSdbApphelpNotify(
              (LPCWSTR)(const void *)(guard + 0x4000u - 4u),
              &db_main_guid,
              main_ids.ti_hardblock,
              0u) == FALSE);
    CHECK(pSdbApphelpNotify(
              (LPCWSTR)(const void *)(guard + 0x4000u),
              &db_main_guid,
              main_ids.ti_hardblock,
              0u) == FALSE);

    /* NUL-terminated pszExeName flush before guard page succeeds. */
    WCHAR flush_exe[4] = { L'O', L'K', L'!', L'\0' };
    memcpy(guard + 0x4000u - sizeof(flush_exe), flush_exe, sizeof(flush_exe));
    CHECK(pSdbApphelpNotify(
              (LPCWSTR)(const void *)(guard + 0x4000u - sizeof(flush_exe)),
              &db_main_guid,
              main_ids.ti_hardblock,
              0u) == TRUE);

    CHECK(VirtualFree(guard, 0, MEM_RELEASE));

    /* ------------------------------------------------------------------ */
    /* 5. Unregister transitions valid DB query from TRUE to FALSE        */
    /* ------------------------------------------------------------------ */
    CHECK(pSdbUnregisterDatabase(&db_main_guid) == TRUE);
    CHECK(pSdbApphelpNotify(exe_path, &db_main_guid, main_ids.ti_hardblock, 0x8664u) == FALSE);
    CHECK(pSdbUnregisterDatabase(&db_mut_guid) == TRUE);

    DeleteFileW(sdb_main_path);
    DeleteFileW(sdb_mut_path);
    RemoveDirectoryW(work_dir);

    CHECK(FreeLibrary(app));
    puts("PASS zero_notify383");
    return 0;
}
