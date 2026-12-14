// Dynamic Win64 guest test for apphelp.dll debug-option, AppHelp debug
// parameters (bound to live APPHELPINFOCONTEXT handles from sdb98), and
// search-path hash-cache diagnostic exports (shim182.rs):
// - SdbGetShowDebugInfoOption
// - SdbGetShowDebugInfoOptionValue
// - SdbSetApphelpDebugParameters
// - SdbDumpSearchPathPartCaches
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define GET(mod, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p##name != NULL)

typedef DWORD  (WINAPI *SdbGetShowDebugInfoOptionFn)(void);
typedef DWORD  (WINAPI *SdbGetShowDebugInfoOptionValueFn)(void);
typedef BOOL   (WINAPI *SdbSetApphelpDebugParametersFn)(HANDLE, LPCWSTR, BOOL, BOOL, LPCWSTR);
typedef void   (WINAPI *SdbDumpSearchPathPartCachesFn)(const void *);

typedef HANDLE (WINAPI *SdbOpenApphelpInformationFn)(const GUID *, const GUID *);
typedef DWORD  (WINAPI *SdbQueryApphelpInformationFn)(HANDLE, INT, void *, DWORD);
typedef BOOL   (WINAPI *SdbCloseApphelpInformationFn)(HANDLE);
typedef BOOL   (WINAPI *SdbRegisterDatabaseFn)(LPCWSTR, DWORD);
typedef BOOL   (WINAPI *SdbUnregisterDatabaseFn)(const GUID *);

typedef LONG (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegCloseKeyFn)(HKEY);

#define APPHELP_CTX_SIZE          0xD8u
#define APPHELP_CTX_OFF_OFFLINE   0xB0u
#define APPHELP_CTX_OFF_HTMLHELP  0xB4u
#define APPHELP_CTX_OFF_CHM       0xB8u
#define APPHELP_CTX_OFF_DETAILS   0xC8u

#define SEARCHPATHPART_SIZE       0x30u
#define SEARCHPATHPART_OFF_FILES  0x10u
#define SEARCHPATHPART_OFF_DIRS   0x18u

#define TAG_DATABASE              0x7001u
#define TAG_EXE                   0x7007u
#define TAG_APPHELP               0x700Du
#define TAG_LINK                  0x700Eu
#define TAG_STRINGTABLE           0x7801u
#define TAG_INDEXES               0x7802u
#define TAG_INDEX                 0x7803u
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

typedef struct {
    uint16_t length;
    uint16_t max_length;
    uint32_t pad;
    WCHAR   *buffer;
} GuestUnicodeString;

typedef struct {
    const WCHAR *key;
    uintptr_t    data;
    const void  *next;
} GuestHashEntry;

typedef struct {
    int32_t     buckets_count;
    uint32_t    pad;
    const void *buckets_ptr;
} GuestHashTable;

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

static DWORD w_list(SdbWriter *w, WORD tag, const void *body, size_t body_len) {
    DWORD off = (DWORD)w->len;
    w_u16(w, tag);
    w_u32(w, (DWORD)body_len);
    w_bytes(w, body, body_len);
    return off;
}

static void w_bin(SdbWriter *w, WORD tag, const void *data, size_t n) {
    w_u16(w, tag);
    w_u32(w, (DWORD)n);
    w_bytes(w, data, n);
}

static void w_dw(SdbWriter *w, WORD tag, DWORD v) { w_u16(w, tag); w_u32(w, v); }
static void w_wd(SdbWriter *w, WORD tag, WORD v) { w_u16(w, tag); w_u16(w, v); }

static DWORD add_st(SdbWriter *st, const WCHAR *s) {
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

static size_t build_index_block(
    BYTE *out,
    size_t cap,
    const GUID *exe_guid,
    DWORD exe_off,
    DWORD html_help_id,
    DWORD details_off
) {
    BYTE idx_exe_mem[64], idx_ah_mem[64], all_mem[256];
    SdbWriter idx_exe = { idx_exe_mem, 0, sizeof(idx_exe_mem) };
    SdbWriter idx_ah = { idx_ah_mem, 0, sizeof(idx_ah_mem) };
    SdbWriter all = { all_mem, 0, sizeof(all_mem) };
    SdbWriter wrap = { out, 0, cap };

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
    const WCHAR *title,
    const WCHAR *link_url
) {
    BYTE st_mem[2048], exe_ah_mem[128], exe_mem[256];
    BYTE link_mem[128], det_ah_mem[256], db_mem[1024], idx_mem[256];
    SdbWriter st = { st_mem, 0, sizeof(st_mem) };
    SdbWriter exe_ah = { exe_ah_mem, 0, sizeof(exe_ah_mem) };
    SdbWriter exe = { exe_mem, 0, sizeof(exe_mem) };
    SdbWriter link = { link_mem, 0, sizeof(link_mem) };
    SdbWriter det_ah = { det_ah_mem, 0, sizeof(det_ah_mem) };
    SdbWriter db = { db_mem, 0, sizeof(db_mem) };
    SdbWriter w = { out, 0, cap };

    DWORD s_dbname = add_st(&st, L"ZeroShim182DB");
    DWORD s_exe = add_st(&st, L"shim182.exe");
    DWORD s_app = add_st(&st, L"Shim182 App");
    DWORD s_vendor = add_st(&st, L"Shim182 Labs");
    DWORD s_url = add_st(&st, link_url);
    DWORD s_link_text = add_st(&st, L"Shim182 Link");
    DWORD s_title = add_st(&st, title);
    DWORD s_details = add_st(&st, L"Shim182 Details");
    DWORD s_contact = add_st(&st, L"shim182@example.invalid");

    w_dw(&exe_ah, TAG_HTMLHELPID, html_help_id);
    w_dw(&exe_ah, TAG_PROBLEMSEVERITY, 3u);
    w_dw(&exe_ah, TAG_FLAGS, 0x25u);

    w_dw(&exe, TAG_NAME, s_exe);
    w_dw(&exe, TAG_APP_NAME, s_app);
    w_dw(&exe, TAG_VENDOR, s_vendor);
    w_bin(&exe, TAG_EXE_ID, exe_guid, sizeof(*exe_guid));
    w_list(&exe, TAG_APPHELP, exe_ah.buf, exe_ah.len);

    w_dw(&link, TAG_LINK_URL, s_url);
    w_dw(&link, TAG_LINK_TEXT, s_link_text);

    w_dw(&det_ah, TAG_HTMLHELPID, html_help_id);
    w_dw(&det_ah, TAG_PROBLEMSEVERITY, 3u);
    w_dw(&det_ah, TAG_FLAGS, 0x25u);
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

static BOOL write_all(LPCWSTR path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static uint32_t rd_u32(const BYTE *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static GuestUnicodeString rd_us(const BYTE *p, size_t off) {
    GuestUnicodeString us;
    memset(&us, 0, sizeof(us));
    memcpy(&us, p + off, sizeof(us));
    return us;
}

static void wr_us(BYTE *p, size_t off, const GuestUnicodeString *us) {
    memcpy(p + off, us, sizeof(*us));
}

static void wr_ptr(BYTE *p, size_t off, const void *ptr) {
    uintptr_t v = (uintptr_t)ptr;
    memcpy(p + off, &v, sizeof(v));
}

static int check_us_equals(const GuestUnicodeString *us, const WCHAR *expected) {
    size_t n = wcslen(expected);
    if (us->buffer == NULL) return 0;
    if (us->length != (uint16_t)(n * sizeof(WCHAR))) return 0;
    if (us->max_length < (uint16_t)((n + 1) * sizeof(WCHAR))) return 0;
    if (memcmp(us->buffer, expected, (n + 1) * sizeof(WCHAR)) != 0) return 0;
    return 1;
}

static int query_wide_equals(
    SdbQueryApphelpInformationFn query_fn,
    HANDLE ctx,
    INT cls,
    const WCHAR *expected
) {
    DWORD expect_bytes = (DWORD)((wcslen(expected) + 1) * sizeof(WCHAR));
    DWORD req = query_fn(ctx, cls, NULL, 0);
    if (req != expect_bytes) return 0;
    WCHAR buf[256];
    if (req > sizeof(buf)) return 0;
    memset(buf, 0, sizeof(buf));
    if (query_fn(ctx, cls, buf, req) != req) return 0;
    return wcscmp(buf, expected) == 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE app = LoadLibraryA("apphelp.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(k32 != NULL && app != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(app) && is_port_builtin(adv));

    GET(app, SdbGetShowDebugInfoOptionFn, SdbGetShowDebugInfoOption);
    GET(app, SdbGetShowDebugInfoOptionValueFn, SdbGetShowDebugInfoOptionValue);
    GET(app, SdbSetApphelpDebugParametersFn, SdbSetApphelpDebugParameters);
    GET(app, SdbDumpSearchPathPartCachesFn, SdbDumpSearchPathPartCaches);

    GET(app, SdbOpenApphelpInformationFn, SdbOpenApphelpInformation);
    GET(app, SdbQueryApphelpInformationFn, SdbQueryApphelpInformation);
    GET(app, SdbCloseApphelpInformationFn, SdbCloseApphelpInformation);
    GET(app, SdbRegisterDatabaseFn, SdbRegisterDatabase);
    GET(app, SdbUnregisterDatabaseFn, SdbUnregisterDatabase);

    GET(adv, RegCreateKeyExWFn, RegCreateKeyExW);
    GET(adv, RegSetValueExWFn, RegSetValueExW);
    GET(adv, RegDeleteValueWFn, RegDeleteValueW);
    GET(adv, RegCloseKeyFn, RegCloseKey);

    const DWORD sentinel_err = 0x18204321UL;
    static const WCHAR kAppCompatKey[] =
        L"Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags";
    static const WCHAR kShowDebugVal[] = L"ShowDebugInfo";

    /* ------------------------------------------------------------------ */
    /* 1. SdbGetShowDebugInfoOptionValue & SdbGetShowDebugInfoOption      */
    /* ------------------------------------------------------------------ */
    SetEnvironmentVariableW(L"SHIM_DEBUG_LEVEL", L"2");
    SetLastError(sentinel_err);

    /* Uninitialized cached value is 0 before SdbGetShowDebugInfoOption runs. */
    CHECK(pSdbGetShowDebugInfoOptionValue() == 0u);
    CHECK(GetLastError() == sentinel_err);

    /* Ensure ShowDebugInfo is absent first, then verify disabled state (1). */
    HKEY hkey = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(
              HKEY_CURRENT_USER, kAppCompatKey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hkey, &disp) ==
          ERROR_SUCCESS);
    (void)pRegDeleteValueW(hkey, kShowDebugVal);

    SetLastError(sentinel_err);
    CHECK(pSdbGetShowDebugInfoOption() == 1u);
    CHECK(pSdbGetShowDebugInfoOptionValue() == 1u);
    CHECK(GetLastError() == sentinel_err);

    /* REG_DWORD = 1 -> enabled (2). */
    DWORD dw_val = 1u;
    CHECK(pRegSetValueExW(hkey, kShowDebugVal, 0, REG_DWORD, (const BYTE *)&dw_val, sizeof(dw_val)) ==
          ERROR_SUCCESS);
    SetLastError(sentinel_err);
    CHECK(pSdbGetShowDebugInfoOption() == 2u);
    CHECK(pSdbGetShowDebugInfoOptionValue() == 2u);
    CHECK(GetLastError() == sentinel_err);

    /* Any non-zero REG_DWORD (e.g. 0x10) -> enabled (2). */
    dw_val = 0x10u;
    CHECK(pRegSetValueExW(hkey, kShowDebugVal, 0, REG_DWORD, (const BYTE *)&dw_val, sizeof(dw_val)) ==
          ERROR_SUCCESS);
    CHECK(pSdbGetShowDebugInfoOption() == 2u);
    CHECK(pSdbGetShowDebugInfoOptionValue() == 2u);

    /* REG_DWORD = 0 -> resets to disabled (1). */
    dw_val = 0u;
    CHECK(pRegSetValueExW(hkey, kShowDebugVal, 0, REG_DWORD, (const BYTE *)&dw_val, sizeof(dw_val)) ==
          ERROR_SUCCESS);
    CHECK(pSdbGetShowDebugInfoOption() == 1u);
    CHECK(pSdbGetShowDebugInfoOptionValue() == 1u);

    /* Negative registry value types: REG_SZ, REG_BINARY, short REG_DWORD -> disabled (1). */
    static const WCHAR kOneStr[] = L"1";
    CHECK(pRegSetValueExW(hkey, kShowDebugVal, 0, REG_SZ, (const BYTE *)kOneStr, sizeof(kOneStr)) ==
          ERROR_SUCCESS);
    CHECK(pSdbGetShowDebugInfoOption() == 1u);
    CHECK(pSdbGetShowDebugInfoOptionValue() == 1u);

    BYTE bin_one[4] = {1, 0, 0, 0};
    CHECK(pRegSetValueExW(hkey, kShowDebugVal, 0, REG_BINARY, bin_one, sizeof(bin_one)) ==
          ERROR_SUCCESS);
    CHECK(pSdbGetShowDebugInfoOption() == 1u);
    CHECK(pSdbGetShowDebugInfoOptionValue() == 1u);

    BYTE short_dw[2] = {1, 0};
    CHECK(pRegSetValueExW(hkey, kShowDebugVal, 0, REG_DWORD, short_dw, sizeof(short_dw)) ==
          ERROR_SUCCESS);
    CHECK(pSdbGetShowDebugInfoOption() == 1u);
    CHECK(pSdbGetShowDebugInfoOptionValue() == 1u);

    (void)pRegDeleteValueW(hkey, kShowDebugVal);
    CHECK(pRegCloseKey(hkey) == ERROR_SUCCESS);
    SetLastError(sentinel_err);
    CHECK(pSdbGetShowDebugInfoOption() == 1u);
    CHECK(GetLastError() == sentinel_err);

    /* Shared two-page allocation (second 16 KiB page PAGE_NOACCESS) for invalid-page tests. */
    BYTE *guard_pages = (BYTE *)VirtualAlloc(NULL, 0x8000u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_pages + 0x4000u, 0x4000u, PAGE_NOACCESS, &old_prot));

    /* ------------------------------------------------------------------ */
    /* 2. SdbSetApphelpDebugParameters on live APPHELPINFOCONTEXT         */
    /* ------------------------------------------------------------------ */
    SetEnvironmentVariableW(L"SHIM_DEBUG_LEVEL", L"1");
    SetLastError(sentinel_err);

    /* Negative: NULL, unmapped, forged stack buffer, and forged heap buffer must fail untouched. */
    CHECK(pSdbSetApphelpDebugParameters(NULL, NULL, FALSE, FALSE, NULL) == FALSE);
    CHECK(pSdbSetApphelpDebugParameters((HANDLE)(uintptr_t)0x1000u, NULL, FALSE, FALSE, NULL) ==
          FALSE);
    {
        BYTE fake_stack[APPHELP_CTX_SIZE];
        memset(fake_stack, 0x5A, sizeof(fake_stack));
        CHECK(pSdbSetApphelpDebugParameters((HANDLE)fake_stack, NULL, TRUE, TRUE, NULL) == FALSE);
        for (size_t i = 0; i < sizeof(fake_stack); ++i) {
            CHECK(fake_stack[i] == 0x5A);
        }

        BYTE *fake_heap = (BYTE *)HeapAlloc(GetProcessHeap(), 0, APPHELP_CTX_SIZE);
        CHECK(fake_heap != NULL);
        memset(fake_heap, 0x6B, APPHELP_CTX_SIZE);
        CHECK(pSdbSetApphelpDebugParameters((HANDLE)fake_heap, NULL, TRUE, FALSE, NULL) == FALSE);
        for (size_t i = 0; i < APPHELP_CTX_SIZE; ++i) {
            CHECK(fake_heap[i] == 0x6B);
        }
        CHECK(HeapFree(GetProcessHeap(), 0, fake_heap));
    }
    CHECK(GetLastError() == sentinel_err);

    /* Build primary + override details SDBs in %TEMP% and open a real APPHELPINFOCONTEXT. */
    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 48);

    WCHAR primary_sdb[MAX_PATH];
    WCHAR override_sdb[MAX_PATH];
    swprintf(primary_sdb, MAX_PATH, L"%lszero_shim182_primary.sdb", temp_dir);
    swprintf(override_sdb, MAX_PATH, L"%lszero_shim182_override.sdb", temp_dir);

    static const GUID db_guid = {
        0x18200011u, 0x1234u, 0x5678u, { 0x9a, 0xbc, 0xde, 0xf0, 0x12, 0x34, 0x56, 0x78 }
    };
    static const GUID ov_guid = {
        0x18200013u, 0x1234u, 0x5678u, { 0x9a, 0xbc, 0xde, 0xf0, 0x12, 0x34, 0x56, 0x78 }
    };
    static const GUID exe_guid = {
        0x18200012u, 0xaaaau, 0xbbbbu, { 0xcc, 0xcc, 0xdd, 0xdd, 0xee, 0xee, 0xff, 0xff }
    };

    BYTE sdb_mem[4096];
    size_t primary_len = build_apphelp_sdb(
        sdb_mem, sizeof(sdb_mem), &db_guid, &exe_guid, 4321u,
        L"Primary Title 182", L"https://example.invalid/primary182");
    CHECK(primary_len > 64);
    CHECK(write_all(primary_sdb, sdb_mem, (DWORD)primary_len));

    size_t override_len = build_apphelp_sdb(
        sdb_mem, sizeof(sdb_mem), &ov_guid, &exe_guid, 4321u,
        L"Override Title 182", L"https://example.invalid/override182");
    CHECK(override_len > 64);
    CHECK(write_all(override_sdb, sdb_mem, (DWORD)override_len));

    CHECK(pSdbRegisterDatabase(primary_sdb, 0) == TRUE);

    HANDLE ctx_h = pSdbOpenApphelpInformation(&db_guid, &exe_guid);
    CHECK(ctx_h != NULL);
    BYTE *ctx = (BYTE *)ctx_h;

    /* Baseline consumer queries reflect primary DB. */
    CHECK(query_wide_equals(pSdbQueryApphelpInformation, ctx_h, 8, L"Primary Title 182"));
    CHECK(query_wide_equals(
        pSdbQueryApphelpInformation, ctx_h, 11, L"https://example.invalid/primary182"));

    /* Unaligned wide inputs for details DB override + CHM override. */
    static const WCHAR kChmPath[] = L"C:\\Debug\\custom_apps.chm";
    size_t ov_bytes = (wcslen(override_sdb) + 1) * sizeof(WCHAR);
    BYTE details_unaligned[MAX_PATH * sizeof(WCHAR) + 2];
    BYTE chm_unaligned[sizeof(kChmPath) + 2];
    memset(details_unaligned, 0xCC, sizeof(details_unaligned));
    memset(chm_unaligned, 0xDD, sizeof(chm_unaligned));
    memcpy(details_unaligned + 1, override_sdb, ov_bytes);
    memcpy(chm_unaligned + 1, kChmPath, sizeof(kChmPath));

    SetLastError(sentinel_err);
    CHECK(pSdbSetApphelpDebugParameters(
              ctx_h,
              (LPCWSTR)(const void *)(details_unaligned + 1),
              FALSE,
              FALSE,
              (LPCWSTR)(const void *)(chm_unaligned + 1)) == TRUE);
    CHECK(rd_u32(ctx, APPHELP_CTX_OFF_OFFLINE) == 0u);
    CHECK(rd_u32(ctx, APPHELP_CTX_OFF_HTMLHELP) == 0u);
    {
        GuestUnicodeString chm_us = rd_us(ctx, APPHELP_CTX_OFF_CHM);
        GuestUnicodeString det_us = rd_us(ctx, APPHELP_CTX_OFF_DETAILS);
        CHECK(check_us_equals(&chm_us, kChmPath));
        CHECK(check_us_equals(&det_us, override_sdb));
    }
    CHECK(GetLastError() == sentinel_err);

    /* Real consumers honor pszDetailsDatabase (class 8) and pszChmFile (class 11 hcp://). */
    CHECK(query_wide_equals(pSdbQueryApphelpInformation, ctx_h, 8, L"Override Title 182"));
    {
        WCHAR url_buf[512];
        DWORD req = pSdbQueryApphelpInformation(ctx_h, 11, NULL, 0);
        CHECK(req > 64u && req < sizeof(url_buf));
        memset(url_buf, 0, sizeof(url_buf));
        CHECK(pSdbQueryApphelpInformation(ctx_h, 11, url_buf, req) == req);
        CHECK(wcsncmp(url_buf, L"hcp://services/layout/fullwindow?topic=ms-its%3A", 48) == 0);
        CHECK(wcsstr(url_buf, L"custom_apps.chm%3A%3A/idh_w2_4321.htm") != NULL);
    }

    /* Coercion: bUseHtmlHelp=TRUE with bOfflineContent=FALSE coerces offline -> TRUE
       and switches class 11 to direct HTML Help topic path. */
    SetLastError(sentinel_err);
    CHECK(pSdbSetApphelpDebugParameters(ctx_h, override_sdb, FALSE, TRUE, kChmPath) == TRUE);
    CHECK(rd_u32(ctx, APPHELP_CTX_OFF_OFFLINE) == 1u);
    CHECK(rd_u32(ctx, APPHELP_CTX_OFF_HTMLHELP) == 1u);
    CHECK(GetLastError() == sentinel_err);
    CHECK(query_wide_equals(
        pSdbQueryApphelpInformation, ctx_h, 11, L"C:\\Debug\\custom_apps.chm::/idh_w2_4321.htm"));

    /* Self-aliasing: feeding current owned UNICODE_STRING buffers back in succeeds cleanly. */
    {
        GuestUnicodeString chm_us = rd_us(ctx, APPHELP_CTX_OFF_CHM);
        GuestUnicodeString det_us = rd_us(ctx, APPHELP_CTX_OFF_DETAILS);
        CHECK(pSdbSetApphelpDebugParameters(ctx_h, det_us.buffer, TRUE, FALSE, chm_us.buffer) ==
              TRUE);
        GuestUnicodeString chm_after = rd_us(ctx, APPHELP_CTX_OFF_CHM);
        GuestUnicodeString det_after = rd_us(ctx, APPHELP_CTX_OFF_DETAILS);
        CHECK(check_us_equals(&chm_after, kChmPath));
        CHECK(check_us_equals(&det_after, override_sdb));

        /* Output overlap rejection: query buffer overlapping ctx or owned debug buffer fails. */
        CHECK(pSdbQueryApphelpInformation(ctx_h, 8, ctx, APPHELP_CTX_SIZE) == 0u);
        CHECK(pSdbQueryApphelpInformation(ctx_h, 8, det_after.buffer, det_after.max_length) == 0u);
    }

    /* Invalid pages: straddling PAGE_NOACCESS input and PAGE_NOACCESS output fail safely
       without destroying previously valid debug parameters. */
    {
        WCHAR *straddle = (WCHAR *)(void *)(guard_pages + 0x4000u - 8u);
        straddle[0] = L'Q';
        straddle[1] = L':';
        straddle[2] = L'\\';
        straddle[3] = L'X';
        CHECK(pSdbSetApphelpDebugParameters(ctx_h, straddle, FALSE, FALSE, NULL) == FALSE);
        CHECK(pSdbSetApphelpDebugParameters(ctx_h, override_sdb, FALSE, FALSE, straddle) == FALSE);
        CHECK(pSdbSetApphelpDebugParameters(
                  ctx_h, (LPCWSTR)(uintptr_t)0x1000u, FALSE, FALSE, NULL) == FALSE);
        CHECK(pSdbSetApphelpDebugParameters(
                  ctx_h, override_sdb, TRUE, TRUE, (LPCWSTR)(uintptr_t)0x1000u) == FALSE);
        CHECK(pSdbQueryApphelpInformation(ctx_h, 8, guard_pages + 0x4000u, 64u) == 0u);

        /* Oversized wide string (> 0x7FFE wchars) fails cleanly. */
        const size_t too_long = 0x7FFFu;
        WCHAR *big = (WCHAR *)HeapAlloc(GetProcessHeap(), 0, (too_long + 1u) * sizeof(WCHAR));
        CHECK(big != NULL);
        for (size_t i = 0; i < too_long; ++i) {
            big[i] = L'X';
        }
        big[too_long] = L'\0';
        CHECK(pSdbSetApphelpDebugParameters(ctx_h, big, FALSE, FALSE, NULL) == FALSE);
        CHECK(HeapFree(GetProcessHeap(), 0, big));

        /* Existing valid settings stayed intact after all rejected calls. */
        GuestUnicodeString det_intact = rd_us(ctx, APPHELP_CTX_OFF_DETAILS);
        GuestUnicodeString chm_intact = rd_us(ctx, APPHELP_CTX_OFF_CHM);
        CHECK(check_us_equals(&det_intact, override_sdb));
        CHECK(check_us_equals(&chm_intact, kChmPath));
    }

    /* Mutable pointer forgery: overwriting +0xB8/+0xC8 with a live HeapAlloc sentinel must NOT
       free the forged pointer on reset or close; clearing restores primary DB behavior. */
    {
        void *sentinel1 = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 32);
        CHECK(sentinel1 != NULL);
        GuestUnicodeString forged;
        forged.length = 8u;
        forged.max_length = 10u;
        forged.pad = 0u;
        forged.buffer = (WCHAR *)sentinel1;
        wr_us(ctx, APPHELP_CTX_OFF_CHM, &forged);
        wr_us(ctx, APPHELP_CTX_OFF_DETAILS, &forged);

        CHECK(pSdbSetApphelpDebugParameters(ctx_h, NULL, FALSE, FALSE, NULL) == TRUE);
        GuestUnicodeString chm_cleared = rd_us(ctx, APPHELP_CTX_OFF_CHM);
        GuestUnicodeString det_cleared = rd_us(ctx, APPHELP_CTX_OFF_DETAILS);
        CHECK(chm_cleared.buffer == NULL && chm_cleared.length == 0u && chm_cleared.max_length == 0u);
        CHECK(det_cleared.buffer == NULL && det_cleared.length == 0u && det_cleared.max_length == 0u);
        CHECK(query_wide_equals(pSdbQueryApphelpInformation, ctx_h, 8, L"Primary Title 182"));
        CHECK(query_wide_equals(
            pSdbQueryApphelpInformation, ctx_h, 11, L"https://example.invalid/primary182"));
        CHECK(HeapFree(GetProcessHeap(), 0, sentinel1));
    }

    /* Empty string allocates a valid 2-byte NUL UNICODE_STRING; close frees owned buffers
       safely without touching a forged guest pointer. */
    CHECK(pSdbSetApphelpDebugParameters(ctx_h, L"", TRUE, FALSE, kChmPath) == TRUE);
    {
        GuestUnicodeString det_us = rd_us(ctx, APPHELP_CTX_OFF_DETAILS);
        CHECK(check_us_equals(&det_us, L""));

        void *sentinel2 = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 32);
        CHECK(sentinel2 != NULL);
        GuestUnicodeString forged2;
        forged2.length = 6u;
        forged2.max_length = 8u;
        forged2.pad = 0u;
        forged2.buffer = (WCHAR *)sentinel2;
        wr_us(ctx, APPHELP_CTX_OFF_CHM, &forged2);

        CHECK(pSdbCloseApphelpInformation(ctx_h) == TRUE);
        CHECK(pSdbCloseApphelpInformation(ctx_h) == FALSE);
        CHECK(pSdbSetApphelpDebugParameters(ctx_h, NULL, FALSE, FALSE, NULL) == FALSE);
        DWORD dw_out = 0;
        CHECK(pSdbQueryApphelpInformation(ctx_h, 0, &dw_out, sizeof(dw_out)) == 0u);
        CHECK(HeapFree(GetProcessHeap(), 0, sentinel2));
    }

    CHECK(pSdbUnregisterDatabase(&db_guid) == TRUE);
    DeleteFileW(primary_sdb);
    DeleteFileW(override_sdb);

    /* ------------------------------------------------------------------ */
    /* 3. SdbDumpSearchPathPartCaches                                     */
    /* ------------------------------------------------------------------ */
    SetEnvironmentVariableW(L"SHIM_DEBUG_LEVEL", L"3");
    SetLastError(sentinel_err);

    /* Positive: unaligned corroborated SEARCHPATHPART with valid file & dir hash tables. */
    {
        GuestHashEntry f1 = { L"apphelp.dll", 2u, NULL };
        GuestHashEntry f0 = { L"kernel32.dll", 1u, &f1 };
        GuestHashEntry f2 = { L"ntdll.dll", 3u, NULL };
        const void *file_buckets[3] = { &f0, NULL, &f2 };
        GuestHashTable file_table = { 3, 0u, file_buckets };

        GuestHashEntry d2 = { (const WCHAR *)(uintptr_t)0x1000u, 0u, NULL };
        GuestHashEntry d1 = { NULL, 0u, &d2 };
        GuestHashEntry d0 = { L"C:\\Windows\\System32", 0u, &d1 };
        const void *dir_buckets[2] = { NULL, &d0 };
        GuestHashTable dir_table = { 2, 0u, dir_buckets };

        BYTE part_raw[SEARCHPATHPART_SIZE + 2];
        memset(part_raw, 0xA5, sizeof(part_raw));
        memset(part_raw + 1, 0, SEARCHPATHPART_SIZE);
        wr_ptr(part_raw + 1, SEARCHPATHPART_OFF_FILES, &file_table);
        wr_ptr(part_raw + 1, SEARCHPATHPART_OFF_DIRS, &dir_table);

        BYTE snapshot[SEARCHPATHPART_SIZE + 2];
        memcpy(snapshot, part_raw, sizeof(part_raw));

        pSdbDumpSearchPathPartCaches(part_raw + 1);
        CHECK(memcmp(snapshot, part_raw, sizeof(part_raw)) == 0);
        CHECK(GetLastError() == sentinel_err);

        /* Filtered level (0) also completes cleanly. */
        SetEnvironmentVariableW(L"SHIM_DEBUG_LEVEL", L"0");
        SetLastError(sentinel_err);
        pSdbDumpSearchPathPartCaches(part_raw + 1);
        CHECK(memcmp(snapshot, part_raw, sizeof(part_raw)) == 0);
        CHECK(GetLastError() == sentinel_err);
    }

    /* Negative & boundedness: NULL, unmapped, PAGE_NOACCESS straddles, cycles, bad counts. */
    SetEnvironmentVariableW(L"SHIM_DEBUG_LEVEL", L"3");
    SetLastError(sentinel_err);
    pSdbDumpSearchPathPartCaches(NULL);
    pSdbDumpSearchPathPartCaches((const void *)(uintptr_t)0x1000u);
    pSdbDumpSearchPathPartCaches(guard_pages + 0x4000u - 16u);
    {
        GuestHashEntry straddle_e = {
            (const WCHAR *)(void *)(guard_pages + 0x4000u - 8u),
            0u,
            (const void *)(guard_pages + 0x4000u - 8u)
        };
        const void *straddle_buckets[1] = { &straddle_e };
        GuestHashTable straddle_tbl = { 1, 0u, straddle_buckets };
        BYTE straddle_part[SEARCHPATHPART_SIZE];
        memset(straddle_part, 0, sizeof(straddle_part));
        wr_ptr(straddle_part, SEARCHPATHPART_OFF_FILES, &straddle_tbl);
        pSdbDumpSearchPathPartCaches(straddle_part);

        GuestHashEntry cyc_a = { L"cycleA", 0u, NULL };
        GuestHashEntry cyc_b = { L"cycleB", 0u, &cyc_a };
        cyc_a.next = &cyc_b;
        const void *cyc_buckets[1] = { &cyc_a };
        GuestHashTable cyc_table = { 1, 0u, cyc_buckets };
        GuestHashTable bad_table = { 0x7FFFFFFF, 0u, cyc_buckets };

        BYTE bad_part[SEARCHPATHPART_SIZE];
        memset(bad_part, 0, sizeof(bad_part));
        wr_ptr(bad_part, SEARCHPATHPART_OFF_FILES, &cyc_table);
        wr_ptr(bad_part, SEARCHPATHPART_OFF_DIRS, &bad_table);
        pSdbDumpSearchPathPartCaches(bad_part);

        GuestHashTable neg_table = { -5, 0u, cyc_buckets };
        wr_ptr(bad_part, SEARCHPATHPART_OFF_FILES, &neg_table);
        wr_ptr(bad_part, SEARCHPATHPART_OFF_DIRS, (const void *)(uintptr_t)0x1000u);
        pSdbDumpSearchPathPartCaches(bad_part);
    }
    CHECK(GetLastError() == sentinel_err);

    CHECK(VirtualFree(guard_pages, 0, MEM_RELEASE));
    SetEnvironmentVariableW(L"SHIM_DEBUG_LEVEL", NULL);
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(app));

    puts("PASS zero_shim182");
    return 0;
}
