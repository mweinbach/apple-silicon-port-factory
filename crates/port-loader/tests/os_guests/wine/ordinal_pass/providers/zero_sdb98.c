// Dynamic Win64 guest test for apphelp.dll file-info, AppHelp information
// context, and Help Center URL exports (sdb98.rs):
// - SdbGetFileInfo
// - SdbFreeFileInfo
// - SdbOpenApphelpInformation
// - SdbOpenApphelpInformationByID
// - SdbQueryApphelpInformation
// - SdbCloseApphelpInformation
// - SdbCreateHelpCenterURL
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define GET(mod, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p##name != NULL)

typedef void  *(WINAPI *SdbGetFileInfoFn)(HANDLE, LPCWSTR, HANDLE, void *, DWORD, BOOL);
typedef void   (WINAPI *SdbFreeFileInfoFn)(void *);
typedef HANDLE (WINAPI *SdbOpenApphelpInformationFn)(const GUID *, const GUID *);
typedef HANDLE (WINAPI *SdbOpenApphelpInformationByIDFn)(HANDLE, DWORD, DWORD);
typedef DWORD  (WINAPI *SdbQueryApphelpInformationFn)(HANDLE, INT, void *, DWORD);
typedef BOOL   (WINAPI *SdbCloseApphelpInformationFn)(HANDLE);
typedef BOOL   (WINAPI *SdbCreateHelpCenterURLFn)(BOOL, DWORD, DWORD, LPCWSTR, LPWSTR, DWORD *);

typedef HANDLE (WINAPI *SdbInitDatabaseExFn)(DWORD, LPCWSTR, WORD);
typedef BOOL   (WINAPI *SdbOpenLocalDatabaseFn)(HANDLE, LPCWSTR);
typedef HANDLE (WINAPI *SdbGetLocalPDBFn)(HANDLE);
typedef void   (WINAPI *SdbReleaseDatabaseFn)(HANDLE);
typedef DWORD  (WINAPI *SdbFindFirstTagFn)(HANDLE, DWORD, WORD);
typedef BOOL   (WINAPI *SdbTagIDToTagRefFn)(HANDLE, HANDLE, DWORD, DWORD *);
typedef BOOL   (WINAPI *SdbRegisterDatabaseFn)(LPCWSTR, DWORD);
typedef BOOL   (WINAPI *SdbUnregisterDatabaseFn)(const GUID *);

#define TAG_DATABASE              0x7001u
#define TAG_EXE                   0x7007u
#define TAG_APPHELP               0x700Du
#define TAG_LINK                  0x700Eu
#define TAG_STRINGTABLE           0x7801u
#define TAG_INDEXES               0x7802u
#define TAG_INDEX                 0x7803u

#define TAG_APPHELP_SP            0x1005u

#define TAG_INDEX_TAG             0x3802u
#define TAG_INDEX_KEY             0x3803u

#define TAG_PROBLEMSEVERITY       0x4010u
#define TAG_HTMLHELPID            0x4015u
#define TAG_FLAGS                 0x4017u

#define TAG_NAME                  0x6001u
#define TAG_VENDOR                0x6005u
#define TAG_APP_NAME              0x6006u
#define TAG_APPHELP_DETAILS       0x6018u
#define TAG_LINK_URL              0x6019u
#define TAG_LINK_TEXT             0x601Au
#define TAG_APPHELP_TITLE         0x601Bu
#define TAG_APPHELP_CONTACT       0x601Cu

#define TAG_STRINGTABLE_ITEM      0x8801u
#define TAG_EXE_ID                0x9004u
#define TAG_DATABASE_ID           0x9007u
#define TAG_INDEX_BITS            0x9801u

#define HID_NO_DATABASE           0x00000004u
#define SDB_DATABASE_MAIN_SHIM    0x80030000u

#define FILEINFO_FIXED_SIZE       0x1F0u
#define FILEINFO_OFF_HFILE        0x08u
#define FILEINFO_OFF_IMAGE_BASE   0x10u
#define FILEINFO_OFF_IMAGE_SIZE   0x18u
#define FILEINFO_OFF_NEXT         0x20u
#define FILEINFO_OFF_PATH         0x28u
#define FILEINFO_OFF_FREE_0       0x38u

typedef struct {
    BYTE  *buf;
    size_t len;
    size_t cap;
} Writer;

static void w_bytes(Writer *w, const void *p, size_t n) {
    if (w->len + n > w->cap) {
        fprintf(stderr, "FAIL: Writer overflow\n");
        ExitProcess(1);
    }
    if (n > 0) {
        memcpy(w->buf + w->len, p, n);
        w->len += n;
    }
}

static void w_u16(Writer *w, WORD v) { w_bytes(w, &v, 2); }
static void w_u32(Writer *w, DWORD v) { w_bytes(w, &v, 4); }

static DWORD w_list(Writer *w, WORD tag, const void *body, size_t body_len) {
    DWORD off = (DWORD)w->len;
    w_u16(w, tag);
    w_u32(w, (DWORD)body_len);
    w_bytes(w, body, body_len);
    return off;
}

static void w_bin(Writer *w, WORD tag, const void *data, size_t n) {
    w_u16(w, tag);
    w_u32(w, (DWORD)n);
    w_bytes(w, data, n);
}

static void w_dw(Writer *w, WORD tag, DWORD v) { w_u16(w, tag); w_u32(w, v); }
static void w_wd(Writer *w, WORD tag, WORD v) { w_u16(w, tag); w_u16(w, v); }
static void w_null(Writer *w, WORD tag) { w_u16(w, tag); }

static DWORD add_st(Writer *st, const WCHAR *s) {
    DWORD rel = (DWORD)(st->len + 6);
    DWORD bytes = (DWORD)((wcslen(s) + 1) * sizeof(WCHAR));
    w_u16(st, TAG_STRINGTABLE_ITEM);
    w_u32(st, bytes);
    w_bytes(st, s, bytes);
    return rel;
}

static ULONGLONG guid_xor_key(const GUID *g) {
    ULONGLONG lo = 0, hi = 0;
    memcpy(&lo, (const BYTE *)g, 8);
    memcpy(&hi, (const BYTE *)g + 8, 8);
    return lo ^ hi;
}

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static BOOL write_all(LPCWSTR path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static size_t build_index_block(
    BYTE *out,
    size_t cap,
    const GUID *exe_guid,
    DWORD exe_off,
    DWORD html_help_id,
    DWORD details_off
) {
    BYTE idx_exe_mem[64], idx_ah_mem[64], all_mem[256];
    Writer idx_exe = { idx_exe_mem, 0, sizeof(idx_exe_mem) };
    Writer idx_ah = { idx_ah_mem, 0, sizeof(idx_ah_mem) };
    Writer all = { all_mem, 0, sizeof(all_mem) };
    Writer wrap = { out, 0, cap };

    BYTE bits_exe[12];
    ULONGLONG gkey = guid_xor_key(exe_guid);
    memcpy(bits_exe, &gkey, 8);
    memcpy(bits_exe + 8, &exe_off, 4);
    w_wd(&idx_exe, TAG_INDEX_TAG, TAG_EXE);
    w_wd(&idx_exe, TAG_INDEX_KEY, TAG_EXE_ID);
    w_bin(&idx_exe, TAG_INDEX_BITS, bits_exe, sizeof(bits_exe));

    BYTE bits_ah[12];
    ULONGLONG hkey = (ULONGLONG)html_help_id;
    memcpy(bits_ah, &hkey, 8);
    memcpy(bits_ah + 8, &details_off, 4);
    w_wd(&idx_ah, TAG_INDEX_TAG, TAG_APPHELP);
    w_wd(&idx_ah, TAG_INDEX_KEY, TAG_HTMLHELPID);
    w_bin(&idx_ah, TAG_INDEX_BITS, bits_ah, sizeof(bits_ah));

    w_list(&all, TAG_INDEX, idx_exe.buf, idx_exe.len);
    w_list(&all, TAG_INDEX, idx_ah.buf, idx_ah.len);
    w_list(&wrap, TAG_INDEXES, all.buf, all.len);
    return wrap.len;
}

static size_t build_apphelp_sdb(
    BYTE *out,
    size_t cap,
    const GUID *db_guid,
    const GUID *exe_guid,
    DWORD html_help_id,
    DWORD severity,
    DWORD ah_flags
) {
    BYTE st_mem[2048], exe_ah_mem[128], exe_mem[256];
    BYTE link_mem[128], det_ah_mem[256], db_mem[1024], idx_mem[256];
    Writer st = { st_mem, 0, sizeof(st_mem) };
    Writer exe_ah = { exe_ah_mem, 0, sizeof(exe_ah_mem) };
    Writer exe = { exe_mem, 0, sizeof(exe_mem) };
    Writer link = { link_mem, 0, sizeof(link_mem) };
    Writer det_ah = { det_ah_mem, 0, sizeof(det_ah_mem) };
    Writer db = { db_mem, 0, sizeof(db_mem) };
    Writer w = { out, 0, cap };

    DWORD s_dbname = add_st(&st, L"ZeroSdb98DB");
    DWORD s_exe = add_st(&st, L"sample98.exe");
    DWORD s_app = add_st(&st, L"Sample App 98");
    DWORD s_vendor = add_st(&st, L"Contoso Labs");
    DWORD s_url = add_st(&st, L"https://example.invalid/kb/98");
    DWORD s_link_text = add_st(&st, L"More Info 98");
    DWORD s_title = add_st(&st, L"AppHelp Title 98");
    DWORD s_details = add_st(&st, L"AppHelp Details 98");
    DWORD s_contact = add_st(&st, L"support@example.invalid");

    w_dw(&exe_ah, TAG_HTMLHELPID, html_help_id);
    w_dw(&exe_ah, TAG_PROBLEMSEVERITY, severity);
    w_dw(&exe_ah, TAG_FLAGS, ah_flags);
    w_null(&exe_ah, TAG_APPHELP_SP);

    w_dw(&exe, TAG_NAME, s_exe);
    w_dw(&exe, TAG_APP_NAME, s_app);
    w_dw(&exe, TAG_VENDOR, s_vendor);
    w_bin(&exe, TAG_EXE_ID, exe_guid, sizeof(*exe_guid));
    w_list(&exe, TAG_APPHELP, exe_ah.buf, exe_ah.len);

    w_dw(&link, TAG_LINK_URL, s_url);
    w_dw(&link, TAG_LINK_TEXT, s_link_text);

    w_dw(&det_ah, TAG_HTMLHELPID, html_help_id);
    w_dw(&det_ah, TAG_PROBLEMSEVERITY, severity);
    w_dw(&det_ah, TAG_FLAGS, ah_flags);
    w_list(&det_ah, TAG_LINK, link.buf, link.len);
    w_dw(&det_ah, TAG_APPHELP_TITLE, s_title);
    w_dw(&det_ah, TAG_APPHELP_DETAILS, s_details);
    w_dw(&det_ah, TAG_APPHELP_CONTACT, s_contact);

    w_dw(&db, TAG_NAME, s_dbname);
    w_bin(&db, TAG_DATABASE_ID, db_guid, sizeof(*db_guid));
    DWORD exe_rel = w_list(&db, TAG_EXE, exe.buf, exe.len);
    DWORD det_rel = w_list(&db, TAG_APPHELP, det_ah.buf, det_ah.len);

    size_t idx_len = build_index_block(idx_mem, sizeof(idx_mem), exe_guid, 0, html_help_id, 0);
    DWORD db_start = (DWORD)(12 + idx_len + 6);
    size_t idx_len2 = build_index_block(
        idx_mem, sizeof(idx_mem), exe_guid, db_start + exe_rel, html_help_id, db_start + det_rel
    );
    if (idx_len != idx_len2) return 0;

    w_u32(&w, 2);
    w_u32(&w, 1);
    w_bytes(&w, "sdbf", 4);
    w_bytes(&w, idx_mem, idx_len2);
    w_list(&w, TAG_DATABASE, db.buf, db.len);
    w_list(&w, TAG_STRINGTABLE, st.buf, st.len);
    return w.len;
}

static int check_wide_query(
    SdbQueryApphelpInformationFn query_fn,
    HANDLE ctx,
    INT cls,
    const WCHAR *expected
) {
    DWORD expect_bytes = (DWORD)((wcslen(expected) + 1) * sizeof(WCHAR));
    DWORD req = query_fn(ctx, cls, NULL, 0);
    CHECK(req == expect_bytes);

    unsigned char guard[256];
    memset(guard, 0xA5, sizeof(guard));
    // Short buffer returns required bytes without writing
    DWORD short_req = query_fn(ctx, cls, guard + 1, 2);
    CHECK(short_req == expect_bytes);
    CHECK(guard[1] == 0xA5 && guard[2] == 0xA5);

    // Exact unaligned buffer receives full NUL-terminated UTF-16LE string
    CHECK(expect_bytes + 4 <= sizeof(guard));
    DWORD got = query_fn(ctx, cls, guard + 1, expect_bytes);
    CHECK(got == expect_bytes);
    CHECK(guard[0] == 0xA5 && guard[1 + expect_bytes] == 0xA5);

    WCHAR tmp[128];
    memset(tmp, 0, sizeof(tmp));
    memcpy(tmp, guard + 1, expect_bytes);
    CHECK(wcscmp(tmp, expected) == 0);
    return 0;
}

int main(void) {
    HMODULE app = LoadLibraryW(L"apphelp.dll");
    CHECK(app != NULL);

    GET(app, SdbGetFileInfoFn, SdbGetFileInfo);
    GET(app, SdbFreeFileInfoFn, SdbFreeFileInfo);
    GET(app, SdbOpenApphelpInformationFn, SdbOpenApphelpInformation);
    GET(app, SdbOpenApphelpInformationByIDFn, SdbOpenApphelpInformationByID);
    GET(app, SdbQueryApphelpInformationFn, SdbQueryApphelpInformation);
    GET(app, SdbCloseApphelpInformationFn, SdbCloseApphelpInformation);
    GET(app, SdbCreateHelpCenterURLFn, SdbCreateHelpCenterURL);

    GET(app, SdbInitDatabaseExFn, SdbInitDatabaseEx);
    GET(app, SdbOpenLocalDatabaseFn, SdbOpenLocalDatabase);
    GET(app, SdbGetLocalPDBFn, SdbGetLocalPDB);
    GET(app, SdbReleaseDatabaseFn, SdbReleaseDatabase);
    GET(app, SdbFindFirstTagFn, SdbFindFirstTag);
    GET(app, SdbTagIDToTagRefFn, SdbTagIDToTagRef);
    GET(app, SdbRegisterDatabaseFn, SdbRegisterDatabase);
    GET(app, SdbUnregisterDatabaseFn, SdbUnregisterDatabase);

    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 48);

    WCHAR sample_path[MAX_PATH];
    WCHAR missing_path[MAX_PATH];
    WCHAR sdb_path[MAX_PATH];
    swprintf(sample_path, MAX_PATH, L"%lszero_sdb98_sample.bin", temp_dir);
    swprintf(missing_path, MAX_PATH, L"%lszero_sdb98_missing.bin", temp_dir);
    swprintf(sdb_path, MAX_PATH, L"%lszero_sdb98_custom.sdb", temp_dir);

    const char payload[] = "zero_sdb98 guest sample payload";
    CHECK(write_all(sample_path, payload, (DWORD)(sizeof(payload) - 1)));
    DeleteFileW(missing_path);

    // -----------------------------------------------------------------------
    // 1. SdbGetFileInfo / SdbFreeFileInfo
    // -----------------------------------------------------------------------
    CHECK(pSdbGetFileInfo(NULL, NULL, INVALID_HANDLE_VALUE, NULL, 0, TRUE) == NULL);
    CHECK(pSdbGetFileInfo(NULL, missing_path, INVALID_HANDLE_VALUE, NULL, 0, TRUE) == NULL);
    CHECK(pSdbGetFileInfo(NULL, sample_path, INVALID_HANDLE_VALUE, NULL, 0, FALSE) == NULL);

    unsigned char *fi1 = (unsigned char *)pSdbGetFileInfo(
        NULL, sample_path, INVALID_HANDLE_VALUE, NULL, 0, TRUE
    );
    CHECK(fi1 != NULL);
    CHECK(rd_u64(fi1, FILEINFO_OFF_HFILE) == (uint64_t)(uintptr_t)INVALID_HANDLE_VALUE);
    CHECK(rd_u64(fi1, FILEINFO_OFF_IMAGE_BASE) == 0ULL);
    CHECK(rd_u32(fi1, FILEINFO_OFF_IMAGE_SIZE) == 0u);
    CHECK(rd_u64(fi1, FILEINFO_OFF_NEXT) == 0ULL);
    LPCWSTR fi1_path = (LPCWSTR)(uintptr_t)rd_u64(fi1, FILEINFO_OFF_PATH);
    CHECK(fi1_path == (LPCWSTR)(fi1 + FILEINFO_FIXED_SIZE));
    CHECK(_wcsicmp(fi1_path, sample_path) == 0);

    // Guest-written child slots cannot transfer ownership.
    void *sub_alloc = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 48);
    CHECK(sub_alloc != NULL);
    wr_u64(fi1, FILEINFO_OFF_FREE_0, (uint64_t)(uintptr_t)sub_alloc);
    pSdbFreeFileInfo(fi1);
    CHECK(HeapFree(GetProcessHeap(), 0, sub_alloc));
    pSdbFreeFileInfo(fi1);
    pSdbFreeFileInfo(NULL);

    HANDLE hsdb_fi = pSdbInitDatabaseEx(HID_NO_DATABASE, NULL, 0x014Cu);
    CHECK(hsdb_fi != NULL);
    unsigned char *fi_a = (unsigned char *)pSdbGetFileInfo(
        hsdb_fi, sample_path, INVALID_HANDLE_VALUE, NULL, 0, FALSE
    );
    CHECK(fi_a != NULL);

    // Case-insensitive cache hit returns identical pointer
    WCHAR upper_sample[MAX_PATH];
    size_t slen = wcslen(sample_path);
    for (size_t i = 0; i <= slen; ++i) {
        WCHAR c = sample_path[i];
        upper_sample[i] = (c >= L'a' && c <= L'z') ? (WCHAR)(c - L'a' + L'A') : c;
    }
    void *fi_a_hit = pSdbGetFileInfo(
        hsdb_fi, upper_sample, INVALID_HANDLE_VALUE, NULL, 0, FALSE
    );
    CHECK(fi_a_hit == fi_a);

    // Verbatim image_base mode skips disk existence check and links pNext -> fi_a
    unsigned char fake_img[64];
    memset(fake_img, 0x4D, sizeof(fake_img));
    const WCHAR *virt_path = L"C:\\Virtual\\ZeroSdb98Mem.exe";
    unsigned char *fi_b = (unsigned char *)pSdbGetFileInfo(
        hsdb_fi, virt_path, INVALID_HANDLE_VALUE, fake_img, (DWORD)sizeof(fake_img), FALSE
    );
    CHECK(fi_b != NULL && fi_b != fi_a);
    CHECK(rd_u64(fi_b, FILEINFO_OFF_IMAGE_BASE) == (uint64_t)(uintptr_t)fake_img);
    CHECK(rd_u32(fi_b, FILEINFO_OFF_IMAGE_SIZE) == (DWORD)sizeof(fake_img));
    CHECK(rd_u64(fi_b, FILEINFO_OFF_NEXT) == (uint64_t)(uintptr_t)fi_a);
    LPCWSTR fi_b_path = (LPCWSTR)(uintptr_t)rd_u64(fi_b, FILEINFO_OFF_PATH);
    CHECK(wcscmp(fi_b_path, virt_path) == 0);

    pSdbFreeFileInfo(fi_a);
    CHECK(rd_u64(fi_b, FILEINFO_OFF_NEXT) == 0ULL);
    pSdbFreeFileInfo(fi_b);
    pSdbReleaseDatabase(hsdb_fi);

    // -----------------------------------------------------------------------
    // 2. SdbCreateHelpCenterURL
    // -----------------------------------------------------------------------
    unsigned char cb_guard[12];
    memset(cb_guard, 0x5A, sizeof(cb_guard));
    DWORD *unaligned_cb = (DWORD *)(cb_guard + 1);

    // Custom DB (bit 31 clear) with NULL URL fails and preserves *pcb
    wr_u32(cb_guard, 1, 0xCAFEBABEu);
    CHECK(pSdbCreateHelpCenterURL(FALSE, 0, 77, NULL, NULL, unaligned_cb) == FALSE);
    CHECK(rd_u32(cb_guard, 1) == 0xCAFEBABEu);

    const WCHAR *custom_url = L"https://example.invalid/help?topic=98&mode=test";
    DWORD expect_custom_bytes = (DWORD)((wcslen(custom_url) + 1) * sizeof(WCHAR));
    wr_u32(cb_guard, 1, 0u);
    CHECK(pSdbCreateHelpCenterURL(FALSE, 0, 77, custom_url, NULL, unaligned_cb) == TRUE);
    CHECK(rd_u32(cb_guard, 1) == expect_custom_bytes);
    CHECK(cb_guard[0] == 0x5A && cb_guard[5] == 0x5A);

    // Undersized buffer returns FALSE without modifying *pcb or out_buf
    unsigned char url_guard[512];
    memset(url_guard, 0xCC, sizeof(url_guard));
    LPWSTR unaligned_out = (LPWSTR)(url_guard + 1);
    wr_u32(cb_guard, 1, expect_custom_bytes - 2u);
    CHECK(pSdbCreateHelpCenterURL(FALSE, 0, 77, custom_url, unaligned_out, unaligned_cb) == FALSE);
    CHECK(rd_u32(cb_guard, 1) == expect_custom_bytes - 2u);
    CHECK(url_guard[1] == 0xCC);

    // Exact unaligned buffer succeeds
    wr_u32(cb_guard, 1, expect_custom_bytes);
    CHECK(pSdbCreateHelpCenterURL(FALSE, 0, 77, custom_url, unaligned_out, unaligned_cb) == TRUE);
    CHECK(rd_u32(cb_guard, 1) == expect_custom_bytes);
    CHECK(url_guard[0] == 0xCC && url_guard[1 + expect_custom_bytes] == 0xCC);
    WCHAR url_copy[256];
    memset(url_copy, 0, sizeof(url_copy));
    memcpy(url_copy, url_guard + 1, expect_custom_bytes);
    CHECK(wcscmp(url_copy, custom_url) == 0);

    // Standard DB (bit 31 set): non-SP vs SP HelpCenter URL
    LANGID lang = GetUserDefaultUILanguage();
    DWORD std_cb = 0;
    CHECK(pSdbCreateHelpCenterURL(FALSE, SDB_DATABASE_MAIN_SHIM, 1234, NULL, NULL, &std_cb) == TRUE);
    CHECK(std_cb > 80u && std_cb < sizeof(url_copy));
    CHECK(pSdbCreateHelpCenterURL(FALSE, SDB_DATABASE_MAIN_SHIM, 1234, NULL, url_copy, &std_cb) == TRUE);
    CHECK(wcsncmp(url_copy, L"hcp://services/layout/fullwindow?topic=ms-its%3A", 48) == 0);
    CHECK(wcsstr(url_copy, L"apps.chm%3A%3A/idh_w2_1234.htm") != NULL);

    DWORD sp_cb = 0;
    CHECK(pSdbCreateHelpCenterURL(TRUE, SDB_DATABASE_MAIN_SHIM, 5678, NULL, NULL, &sp_cb) == TRUE);
    CHECK(sp_cb > 80u && sp_cb < sizeof(url_copy));
    CHECK(pSdbCreateHelpCenterURL(TRUE, SDB_DATABASE_MAIN_SHIM, 5678, NULL, url_copy, &sp_cb) == TRUE);
    WCHAR sp_tail[64];
    swprintf(sp_tail, 64, L"apps_sp.chm%%3A%%3A/idh_w2_5678_%x.htm", (unsigned)lang);
    CHECK(wcsncmp(url_copy, L"hcp://services/layout/fullwindow?topic=ms-its%3A", 48) == 0);
    CHECK(wcsstr(url_copy, sp_tail) != NULL);

    // -----------------------------------------------------------------------
    // 3. SdbOpenApphelpInformation / ByID / Query / Close (all 14 classes)
    // -----------------------------------------------------------------------
    static const GUID db_guid = {
        0x98980001u, 0x1234u, 0x5678u, { 0x9a, 0xbc, 0xde, 0xf0, 0x12, 0x34, 0x56, 0x78 }
    };
    static const GUID exe_guid = {
        0x98980002u, 0xaaaau, 0xbbbbu, { 0xcc, 0xcc, 0xdd, 0xdd, 0xee, 0xee, 0xff, 0xff }
    };
    static const GUID missing_guid = {
        0x98980003u, 0x0000u, 0x0000u, { 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x99 }
    };

    BYTE sdb_mem[4096];
    size_t sdb_len = build_apphelp_sdb(sdb_mem, sizeof(sdb_mem), &db_guid, &exe_guid, 4321u, 3u, 0x25u);
    CHECK(sdb_len > 64);
    CHECK(write_all(sdb_path, sdb_mem, (DWORD)sdb_len));
    CHECK(pSdbRegisterDatabase(sdb_path, 0) == TRUE);

    // Negative open checks
    CHECK(pSdbOpenApphelpInformation(NULL, &exe_guid) == NULL);
    CHECK(pSdbOpenApphelpInformation(&db_guid, NULL) == NULL);
    CHECK(pSdbOpenApphelpInformation(&missing_guid, &exe_guid) == NULL);
    CHECK(pSdbOpenApphelpInformation(&db_guid, &missing_guid) == NULL);

    // Open by GUID with unaligned GUID buffers
    unsigned char gbuf[40];
    memset(gbuf, 0x33, sizeof(gbuf));
    memcpy(gbuf + 1, &db_guid, sizeof(GUID));
    memcpy(gbuf + 19, &exe_guid, sizeof(GUID));
    HANDLE ctx = pSdbOpenApphelpInformation((const GUID *)(gbuf + 1), (const GUID *)(gbuf + 19));
    CHECK(ctx != NULL);

    // Class 0: dwApphelpFlags
    unsigned char dw_guard[8];
    memset(dw_guard, 0x55, sizeof(dw_guard));
    CHECK(pSdbQueryApphelpInformation(ctx, 0, dw_guard + 1, 4) == 4u);
    CHECK(rd_u32(dw_guard, 1) == 0x25u);

    // Classes 1, 2, 3: ExeName, AppName, Vendor
    CHECK(check_wide_query(pSdbQueryApphelpInformation, ctx, 1, L"sample98.exe") == 0);
    CHECK(check_wide_query(pSdbQueryApphelpInformation, ctx, 2, L"Sample App 98") == 0);
    CHECK(check_wide_query(pSdbQueryApphelpInformation, ctx, 3, L"Contoso Labs") == 0);

    // Classes 4, 5: HTMLHelpID, ProblemSeverity
    CHECK(pSdbQueryApphelpInformation(ctx, 4, dw_guard + 1, 4) == 4u);
    CHECK(rd_u32(dw_guard, 1) == 4321u);
    CHECK(pSdbQueryApphelpInformation(ctx, 5, dw_guard + 1, 4) == 4u);
    CHECK(rd_u32(dw_guard, 1) == 3u);

    // Resolve the URL directly, before class 6 loads the link field.
    CHECK(check_wide_query(pSdbQueryApphelpInformation, ctx, 11, L"https://example.invalid/kb/98") == 0);

    // Classes 6..10: LinkURL, LinkText, AppTitle, AppDetails, AppContact
    CHECK(check_wide_query(pSdbQueryApphelpInformation, ctx, 6, L"https://example.invalid/kb/98") == 0);
    CHECK(check_wide_query(pSdbQueryApphelpInformation, ctx, 7, L"More Info 98") == 0);
    CHECK(check_wide_query(pSdbQueryApphelpInformation, ctx, 8, L"AppHelp Title 98") == 0);
    CHECK(check_wide_query(pSdbQueryApphelpInformation, ctx, 9, L"AppHelp Details 98") == 0);
    CHECK(check_wide_query(pSdbQueryApphelpInformation, ctx, 10, L"support@example.invalid") == 0);

    // Class 11 after class 6 on custom DB -> returns custom LinkURL verbatim
    CHECK(check_wide_query(pSdbQueryApphelpInformation, ctx, 11, L"https://example.invalid/kb/98") == 0);

    // Class 12: tiExe, Class 13: guidDB (unaligned output)
    CHECK(pSdbQueryApphelpInformation(ctx, 12, dw_guard + 1, 4) == 4u);
    CHECK(rd_u32(dw_guard, 1) != 0u);
    unsigned char g_out[20];
    memset(g_out, 0xEE, sizeof(g_out));
    CHECK(pSdbQueryApphelpInformation(ctx, 13, g_out + 1, 16) == 16u);
    CHECK(g_out[0] == 0xEE && g_out[17] == 0xEE);
    CHECK(memcmp(g_out + 1, &db_guid, 16) == 0);

    // Invalid classes and NULL context
    CHECK(pSdbQueryApphelpInformation(ctx, -1, dw_guard + 1, 4) == 0u);
    CHECK(pSdbQueryApphelpInformation(ctx, 14, dw_guard + 1, 4) == 0u);
    CHECK(pSdbQueryApphelpInformation(NULL, 0, dw_guard + 1, 4) == 0u);

    CHECK(pSdbCloseApphelpInformation(ctx) == TRUE);
    CHECK(pSdbCloseApphelpInformation(ctx) == FALSE);
    CHECK(pSdbCloseApphelpInformation(NULL) == TRUE);

    // Open by ID (`SdbOpenApphelpInformationByID`) with standard DB type
    HANDLE hsdb = pSdbInitDatabaseEx(HID_NO_DATABASE, NULL, 0x014Cu);
    CHECK(hsdb != NULL);
    CHECK(pSdbOpenLocalDatabase(hsdb, sdb_path) == TRUE);
    HANDLE pdb = pSdbGetLocalPDB(hsdb);
    CHECK(pdb != NULL);
    DWORD ti_db = pSdbFindFirstTag(pdb, 0, TAG_DATABASE);
    CHECK(ti_db != 0u);
    DWORD ti_exe = pSdbFindFirstTag(pdb, ti_db, TAG_EXE);
    CHECK(ti_exe != 0u);
    DWORD tr_exe = 0;
    CHECK(pSdbTagIDToTagRef(hsdb, pdb, ti_exe, &tr_exe) == TRUE);

    CHECK(pSdbOpenApphelpInformationByID(NULL, tr_exe, 0) == NULL);
    CHECK(pSdbOpenApphelpInformationByID(hsdb, 0, 0) == NULL);

    HANDLE ctx_id = pSdbOpenApphelpInformationByID(hsdb, tr_exe, SDB_DATABASE_MAIN_SHIM);
    CHECK(ctx_id != NULL);
    CHECK(pSdbQueryApphelpInformation(ctx_id, 0, dw_guard + 1, 4) == 4u);
    CHECK(rd_u32(dw_guard, 1) == 0x25u);
    CHECK(check_wide_query(pSdbQueryApphelpInformation, ctx_id, 1, L"sample98.exe") == 0);
    CHECK(pSdbQueryApphelpInformation(ctx_id, 4, dw_guard + 1, 4) == 4u);
    CHECK(rd_u32(dw_guard, 1) == 4321u);
    CHECK(pSdbQueryApphelpInformation(ctx_id, 12, dw_guard + 1, 4) == 4u);
    CHECK(rd_u32(dw_guard, 1) == ti_exe);

    // Class 11 on standard DB with TAG_APPHELP_SP returns SP hcp:// URL
    DWORD sp_url_bytes = pSdbQueryApphelpInformation(ctx_id, 11, NULL, 0);
    CHECK(sp_url_bytes > 80u && sp_url_bytes < sizeof(url_copy));
    memset(url_copy, 0, sizeof(url_copy));
    CHECK(pSdbQueryApphelpInformation(ctx_id, 11, url_copy, sp_url_bytes) == sp_url_bytes);
    WCHAR sp_tail2[64];
    swprintf(sp_tail2, 64, L"apps_sp.chm%%3A%%3A/idh_w2_4321_%x.htm", (unsigned)lang);
    CHECK(wcsncmp(url_copy, L"hcp://services/layout/fullwindow?topic=ms-its%3A", 48) == 0);
    CHECK(wcsstr(url_copy, sp_tail2) != NULL);

    // Closing ByID context must NOT release caller's hsdb
    CHECK(pSdbCloseApphelpInformation(ctx_id) == TRUE);
    CHECK(pSdbGetLocalPDB(hsdb) == pdb);

    pSdbReleaseDatabase(hsdb);
    CHECK(pSdbUnregisterDatabase(&db_guid) == TRUE);

    DeleteFileW(sdb_path);
    DeleteFileW(sample_path);
    CHECK(FreeLibrary(app));

    puts("PASS zero_sdb98");
    return 0;
}
