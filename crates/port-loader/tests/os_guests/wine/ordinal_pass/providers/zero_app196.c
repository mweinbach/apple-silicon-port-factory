// Dynamic Win64 guest regression for apphelp.dll AppHelp dialog exports (app196.rs):
// - SdbShowApphelpDialog
// - SdbShowApphelpFromQuery
// Exercises live registered and local SDBs, genuine guest %systemroot%\system32\pcaui.exe
// launch with exact command-line verification, severity/UI suppression contracts,
// unaligned guest memory, and 0x4000 guard-page straddles.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define GET(mod, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p##name != NULL)

typedef BOOL   (WINAPI *SdbShowApphelpDialogFn)(const void *, USHORT, HANDLE *, BOOL *);
typedef BOOL   (WINAPI *SdbShowApphelpFromQueryFn)(LPCWSTR, HANDLE, const void *, BOOL, BOOL *);
typedef BOOL   (WINAPI *SdbRegisterDatabaseFn)(LPCWSTR, DWORD);
typedef BOOL   (WINAPI *SdbUnregisterDatabaseFn)(const GUID *);
typedef HANDLE (WINAPI *SdbInitDatabaseExFn)(DWORD, LPCWSTR, USHORT);
typedef BOOL   (WINAPI *SdbOpenLocalDatabaseFn)(HANDLE, LPCWSTR);
typedef HANDLE (WINAPI *SdbGetLocalPDBFn)(HANDLE);
typedef BOOL   (WINAPI *SdbTagIDToTagRefFn)(HANDLE, HANDLE, DWORD, DWORD *);
typedef void   (WINAPI *SdbReleaseDatabaseFn)(HANDLE);

#define APPHELP_INFO_SIZE          0x58u
#define APPHELP_INFO_OFF_EXE_NAME  0x08u
#define APPHELP_INFO_OFF_TI_EXE    0x20u
#define APPHELP_INFO_OFF_GUID_DB   0x24u

#define SDBQUERYRESULT_SIZE        0x1C8u
#define SDBQUERYRESULT_OFF_APPHELP 0xA4u

#define TAG_DATABASE               0x7001u
#define TAG_EXE                    0x7007u
#define TAG_APPHELP                0x700Du
#define TAG_LINK                   0x700Eu
#define TAG_STRINGTABLE            0x7801u
#define TAG_INDEXES                0x7802u
#define TAG_INDEX                  0x7803u
#define TAG_INDEX_TAG              0x3802u
#define TAG_INDEX_KEY              0x3803u
#define TAG_PROBLEMSEVERITY        0x4010u
#define TAG_HTMLHELPID             0x4015u
#define TAG_FLAGS                  0x4017u
#define TAG_FW_LINK_ID             0x4056u
#define TAG_KB_ARTICLE_ID          0x4057u
#define TAG_EXITCODE               0x405Cu
#define TAG_NAME                   0x6001u
#define TAG_VENDOR                 0x6005u
#define TAG_APP_NAME               0x6006u
#define TAG_APPHELP_DETAILS        0x6018u
#define TAG_LINK_URL               0x6019u
#define TAG_LINK_TEXT              0x601Au
#define TAG_APPHELP_TITLE          0x601Bu
#define TAG_APPHELP_CONTACT        0x601Cu
#define TAG_APPHELP_PACKAGE        0x6033u
#define TAG_STRINGTABLE_ITEM       0x8801u
#define TAG_EXE_ID                 0x9004u
#define TAG_DATABASE_ID            0x9007u
#define TAG_INDEX_BITS             0x9801u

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
    DWORD rel = (DWORD)(st->len + 6);
    DWORD bytes = (DWORD)((wcslen(s) + 1) * sizeof(WCHAR));
    w_u16(st, TAG_STRINGTABLE_ITEM);
    w_u32(st, bytes);
    w_bytes(st, s, bytes);
    return rel;
}

typedef struct {
    GUID         db_guid;
    GUID         exe_guid;
    DWORD        html_help_id;
    DWORD        severity;
    DWORD        fw_link_id;
    DWORD        kb_article_id;
    DWORD        exit_code;
    const WCHAR *exe_app_name;
    const WCHAR *exe_vendor;
    const WCHAR *title;
    const WCHAR *contact;
    const WCHAR *details;
    const WCHAR *link_url;
    const WCHAR *package_name;
} GuestSdbSpec;

static size_t build_sdb(BYTE *out, size_t cap, const GuestSdbSpec *spec, DWORD *ti_exe_out) {
    BYTE st_mem[2048], exe_mem[512], ah_mem[256], det_mem[512], lnk_mem[256];
    BYTE db_mem[1536], idx_mem[128], idx_all_mem[192], idx_wrap_mem[256];
    SdbWriter st = { st_mem, 0, sizeof(st_mem) };
    SdbWriter exe = { exe_mem, 0, sizeof(exe_mem) };
    SdbWriter ah = { ah_mem, 0, sizeof(ah_mem) };
    SdbWriter det = { det_mem, 0, sizeof(det_mem) };
    SdbWriter lnk = { lnk_mem, 0, sizeof(lnk_mem) };
    SdbWriter db = { db_mem, 0, sizeof(db_mem) };
    SdbWriter idx = { idx_mem, 0, sizeof(idx_mem) };
    SdbWriter idx_all = { idx_all_mem, 0, sizeof(idx_all_mem) };
    SdbWriter idx_wrap = { idx_wrap_mem, 0, sizeof(idx_wrap_mem) };
    SdbWriter file = { out, 0, cap };

    DWORD r_dbname = add_st(&st, L"App196DB");
    DWORD r_exename = add_st(&st, L"target196.exe");
    DWORD r_app = spec->exe_app_name ? add_st(&st, spec->exe_app_name) : 0;
    DWORD r_vendor = spec->exe_vendor ? add_st(&st, spec->exe_vendor) : 0;
    DWORD r_title = spec->title ? add_st(&st, spec->title) : 0;
    DWORD r_contact = spec->contact ? add_st(&st, spec->contact) : 0;
    DWORD r_details = spec->details ? add_st(&st, spec->details) : 0;
    DWORD r_url = spec->link_url ? add_st(&st, spec->link_url) : 0;
    DWORD r_pkg = spec->package_name ? add_st(&st, spec->package_name) : 0;

    w_dw(&ah, TAG_HTMLHELPID, spec->html_help_id);
    w_dw(&ah, TAG_PROBLEMSEVERITY, spec->severity);
    w_dw(&ah, TAG_FLAGS, 1u);
    if (spec->fw_link_id) w_dw(&ah, TAG_FW_LINK_ID, spec->fw_link_id);
    if (spec->kb_article_id) w_dw(&ah, TAG_KB_ARTICLE_ID, spec->kb_article_id);
    if (spec->exit_code) w_dw(&ah, TAG_EXITCODE, spec->exit_code);
    if (r_pkg) w_dw(&ah, TAG_APPHELP_PACKAGE, r_pkg);

    w_dw(&exe, TAG_NAME, r_exename);
    if (r_app) w_dw(&exe, TAG_APP_NAME, r_app);
    if (r_vendor) w_dw(&exe, TAG_VENDOR, r_vendor);
    w_bin(&exe, TAG_EXE_ID, &spec->exe_guid, sizeof(GUID));
    w_list(&exe, TAG_APPHELP, ah.buf, ah.len);

    w_dw(&det, TAG_HTMLHELPID, spec->html_help_id);
    if (r_title) w_dw(&det, TAG_APPHELP_TITLE, r_title);
    if (r_contact) w_dw(&det, TAG_APPHELP_CONTACT, r_contact);
    if (r_details) w_dw(&det, TAG_APPHELP_DETAILS, r_details);
    if (r_url) {
        w_dw(&lnk, TAG_LINK_URL, r_url);
        w_list(&det, TAG_LINK, lnk.buf, lnk.len);
    }

    w_dw(&db, TAG_NAME, r_dbname);
    w_bin(&db, TAG_DATABASE_ID, &spec->db_guid, sizeof(GUID));
    DWORD exe_rel = w_list(&db, TAG_EXE, exe.buf, exe.len);
    DWORD det_rel = w_list(&db, TAG_APPHELP, det.buf, det.len);

    /* Index size is fixed: TAG_INDEXES(6) + TAG_INDEX(6) + TAG_INDEX_TAG(4) +
       TAG_INDEX_KEY(4) + TAG_INDEX_BITS(6+12) = 38 bytes. */
    const DWORD idx_total = 38u;
    DWORD db_abs = 12u + idx_total;
    DWORD ti_exe = db_abs + 6u + exe_rel;
    DWORD det_abs = db_abs + 6u + det_rel;

    BYTE bits[12];
    ULONGLONG hkey = (ULONGLONG)spec->html_help_id;
    memcpy(bits, &hkey, 8);
    memcpy(bits + 8, &det_abs, 4);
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

    if (ti_exe_out) *ti_exe_out = ti_exe;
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

static BOOL wait_and_read_capture(const WCHAR *cap_path, WCHAR *out_buf, size_t out_wchars) {
    for (int attempt = 0; attempt < 400; ++attempt) {
        if (GetFileAttributesW(cap_path) != INVALID_FILE_ATTRIBUTES) {
            HANDLE h = CreateFileW(
                cap_path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
                OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
            if (h != INVALID_HANDLE_VALUE) {
                DWORD got = 0;
                DWORD max_bytes = (DWORD)((out_wchars - 1) * sizeof(WCHAR));
                BOOL ok = ReadFile(h, out_buf, max_bytes, &got, NULL);
                CloseHandle(h);
                if (ok && got >= 2) {
                    out_buf[got / sizeof(WCHAR)] = L'\0';
                    return TRUE;
                }
            }
        }
        Sleep(25);
    }
    return FALSE;
}

static void wr_ptr(BYTE *base, size_t off, const void *p) {
    uintptr_t v = (uintptr_t)p;
    memcpy(base + off, &v, sizeof(v));
}

static void wr_u32(BYTE *base, size_t off, DWORD v) {
    memcpy(base + off, &v, sizeof(v));
}

static void wr_guid(BYTE *base, size_t off, const GUID *g) {
    memcpy(base + off, g, sizeof(GUID));
}

static __declspec(noinline) int run_pcaui_child(void) {
    /* The application directory is System32, including the parent's on-disk
       PE snapshots. Imports must dispatch to the child's live providers. */
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    const WCHAR *cmd = GetCommandLineW();
    CHECK(cmd && wcsstr(cmd, L" -g ") && wcsstr(cmd, L" -x "));
    WCHAR cap_path[MAX_PATH];
    DWORD cap_len = GetEnvironmentVariableW(L"APP196_CAPTURE_FILE", cap_path, MAX_PATH);
    CHECK(cap_len > 0 && cap_len < MAX_PATH);
    WCHAR tmp_path[MAX_PATH + 16];
    swprintf(tmp_path, MAX_PATH + 16, L"%ls.tmp", cap_path);
    DWORD bytes = (DWORD)(wcslen(cmd) * sizeof(WCHAR));
    CHECK(write_file_bytes(tmp_path, cmd, bytes));
    CHECK(MoveFileExW(tmp_path, cap_path, MOVEFILE_REPLACE_EXISTING));
    return 0;
}

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "-g") == 0) return run_pcaui_child();

    HMODULE app = LoadLibraryW(L"apphelp.dll");
    CHECK(app != NULL);
    GET(app, SdbShowApphelpDialogFn, SdbShowApphelpDialog);
    GET(app, SdbShowApphelpFromQueryFn, SdbShowApphelpFromQuery);
    GET(app, SdbRegisterDatabaseFn, SdbRegisterDatabase);
    GET(app, SdbUnregisterDatabaseFn, SdbUnregisterDatabase);
    GET(app, SdbInitDatabaseExFn, SdbInitDatabaseEx);
    GET(app, SdbOpenLocalDatabaseFn, SdbOpenLocalDatabase);
    GET(app, SdbGetLocalPDBFn, SdbGetLocalPDB);
    GET(app, SdbTagIDToTagRefFn, SdbTagIDToTagRef);
    GET(app, SdbReleaseDatabaseFn, SdbReleaseDatabase);

    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 80);
    while (tlen > 0 && (temp_dir[tlen - 1] == L'\\' || temp_dir[tlen - 1] == L'/')) {
        temp_dir[--tlen] = L'\0';
    }

    DWORD pid = GetCurrentProcessId();
    WCHAR sysroot[MAX_PATH];
    WCHAR sys32[MAX_PATH];
    WCHAR pcaui_exe[MAX_PATH];
    WCHAR cap_path[MAX_PATH];
    WCHAR self_exe[MAX_PATH];
    WCHAR missing_root[MAX_PATH];
    WCHAR sdb_block[MAX_PATH];
    WCHAR sdb_allow[MAX_PATH];
    WCHAR sdb_silent[MAX_PATH];
    WCHAR sdb_patch[MAX_PATH];

    swprintf(sysroot, MAX_PATH, L"%ls\\app196_%lu", temp_dir, (unsigned long)pid);
    WCHAR windows[MAX_PATH];
    UINT win_len = GetWindowsDirectoryW(windows, MAX_PATH);
    UINT sys_len = GetSystemDirectoryW(sys32, MAX_PATH);
    CHECK(win_len && win_len < MAX_PATH && sys_len && sys_len < MAX_PATH - 12);
    swprintf(pcaui_exe, MAX_PATH, L"%ls\\pcaui.exe", sys32);
    swprintf(cap_path, MAX_PATH, L"%ls\\cap.bin", sysroot);
    swprintf(missing_root, MAX_PATH, L"%ls\\empty_root", sysroot);
    swprintf(sdb_block, MAX_PATH, L"%ls\\block196.sdb", sysroot);
    swprintf(sdb_allow, MAX_PATH, L"%ls\\allow196.sdb", sysroot);
    swprintf(sdb_silent, MAX_PATH, L"%ls\\silent196.sdb", sysroot);
    swprintf(sdb_patch, MAX_PATH, L"%ls\\patch196.sdb", sysroot);

    CreateDirectoryW(sysroot, NULL);
    CreateDirectoryW(windows, NULL);
    CreateDirectoryW(sys32, NULL);

    DWORD self_len = GetModuleFileNameW(NULL, self_exe, MAX_PATH);
    CHECK(self_len > 0 && self_len < MAX_PATH);
    CHECK(CopyFileW(self_exe, pcaui_exe, TRUE));

    WCHAR orig_sysroot[MAX_PATH];
    DWORD orig_sr_len = GetEnvironmentVariableW(L"SystemRoot", orig_sysroot, MAX_PATH);
    CHECK(SetEnvironmentVariableW(L"SystemRoot", windows));
    CHECK(SetEnvironmentVariableW(L"APP196_CAPTURE_FILE", cap_path));

    const GUID db_block_guid = {
        0x19610001u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x55, 0x55, 0x66, 0x66}
    };
    const GUID db_allow_guid = {
        0x19610002u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x55, 0x55, 0x66, 0x66}
    };
    const GUID db_silent_guid = {
        0x19610003u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x55, 0x55, 0x66, 0x66}
    };
    const GUID db_patch_guid = {
        0x22221111u, 0x1111u, 0x1111u, {0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11}
    };
    const GUID db_unknown_guid = {
        0x1961FFFFu, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x55, 0x55, 0x66, 0x66}
    };
    const GUID exe_guid_1 = {
        0x19620001u, 0xAAAAu, 0xBBBBu, {0xCC, 0xCC, 0xDD, 0xDD, 0xEE, 0xEE, 0xFF, 0xFF}
    };
    const GUID exe_guid_2 = {
        0x19620002u, 0xAAAAu, 0xBBBBu, {0xCC, 0xCC, 0xDD, 0xDD, 0xEE, 0xEE, 0xFF, 0xFF}
    };
    const GUID exe_guid_3 = {
        0x19620003u, 0xAAAAu, 0xBBBBu, {0xCC, 0xCC, 0xDD, 0xDD, 0xEE, 0xEE, 0xFF, 0xFF}
    };
    const GUID exe_guid_4 = {
        0x19620004u, 0xAAAAu, 0xBBBBu, {0xCC, 0xCC, 0xDD, 0xDD, 0xEE, 0xEE, 0xFF, 0xFF}
    };

    BYTE sdb_buf[4096];
    DWORD ti_block = 0, ti_allow = 0, ti_silent = 0, ti_patch = 0;

    GuestSdbSpec spec_block = {
        db_block_guid, exe_guid_1, 1961u, 2u, 4321u, 98765u, 0x55u,
        L"IgnoredExeApp", NULL,
        L"Blocked \"Title\"", L"Contact Vendor", L"Summary \"Details\"",
        L"https://example.invalid/app196", L"Pkg\"196\""
    };
    size_t len_block = build_sdb(sdb_buf, sizeof(sdb_buf), &spec_block, &ti_block);
    CHECK(write_file_bytes(sdb_block, sdb_buf, (DWORD)len_block));

    GuestSdbSpec spec_allow = {
        db_allow_guid, exe_guid_2, 1962u, 1u, 0u, 0u, 0u,
        L"FallbackApp", L"ExeVendor",
        NULL, NULL, NULL, NULL, NULL
    };
    size_t len_allow = build_sdb(sdb_buf, sizeof(sdb_buf), &spec_allow, &ti_allow);
    CHECK(write_file_bytes(sdb_allow, sdb_buf, (DWORD)len_allow));

    GuestSdbSpec spec_silent = {
        db_silent_guid, exe_guid_3, 1963u, 7u, 0u, 0u, 0u,
        L"SilentApp", L"SilentVendor",
        L"SilentTitle", NULL, L"SilentDetails", NULL, NULL
    };
    size_t len_silent = build_sdb(sdb_buf, sizeof(sdb_buf), &spec_silent, &ti_silent);
    CHECK(write_file_bytes(sdb_silent, sdb_buf, (DWORD)len_silent));

    GuestSdbSpec spec_patch = {
        db_patch_guid, exe_guid_4, 1964u, 4u, 0u, 0u, 0u,
        L"PatchApp", L"PatchVendor",
        NULL, NULL, L"PatchWarn", NULL, NULL
    };
    size_t len_patch = build_sdb(sdb_buf, sizeof(sdb_buf), &spec_patch, &ti_patch);
    CHECK(write_file_bytes(sdb_patch, sdb_buf, (DWORD)len_patch));

    CHECK(pSdbRegisterDatabase(sdb_block, 0) == TRUE);
    CHECK(pSdbRegisterDatabase(sdb_allow, 0) == TRUE);
    CHECK(pSdbRegisterDatabase(sdb_silent, 0) == TRUE);

    /* ------------------------------------------------------------------ */
    /* 1. SdbShowApphelpDialog: hardblock + live guest pcaui.exe launch   */
    /* ------------------------------------------------------------------ */
    BYTE info_raw[APPHELP_INFO_SIZE + 4];
    BYTE proc_raw[12];
    BYTE blk_raw[8];
    WCHAR captured[2048];

    memset(info_raw, 0, sizeof(info_raw));
    BYTE *info = info_raw + 1;
    HANDLE *ph_proc = (HANDLE *)(void *)(proc_raw + 1);
    BOOL *pb_block = (BOOL *)(void *)(blk_raw + 1);

    const WCHAR *quoted_exe = L"C:\\Apps\\My \"App\"\\run.exe";
    wr_ptr(info, APPHELP_INFO_OFF_EXE_NAME, quoted_exe);
    wr_u32(info, APPHELP_INFO_OFF_TI_EXE, ti_block);
    wr_guid(info, APPHELP_INFO_OFF_GUID_DB, &db_block_guid);

    HANDLE sentinel_h = (HANDLE)(uintptr_t)0x1234u;
    memcpy(ph_proc, &sentinel_h, sizeof(HANDLE));
    BOOL zero_b = FALSE;
    memcpy(pb_block, &zero_b, sizeof(BOOL));

    DeleteFileW(cap_path);
    CHECK(pSdbShowApphelpDialog(info, 0, ph_proc, pb_block) == TRUE);
    {
        HANDLE got_h = sentinel_h;
        BOOL got_b = FALSE;
        memcpy(&got_h, ph_proc, sizeof(HANDLE));
        memcpy(&got_b, pb_block, sizeof(BOOL));
        CHECK(got_h == NULL);
        CHECK(got_b == TRUE);
    }
    CHECK(wait_and_read_capture(cap_path, captured, 2048));
    CHECK(wcsstr(captured, L" -g {19610001-1111-2222-3333-444455556666} ") != NULL);
    CHECK(wcsstr(captured, L" -x {19620001-AAAA-BBBB-CCCC-DDDDEEEEFFFF} ") != NULL);
    CHECK(wcsstr(captured, L" -a \"Blocked \\\"Title\\\"\" ") != NULL);
    CHECK(wcsstr(captured, L" -v \"Contact Vendor\" ") != NULL);
    CHECK(wcsstr(captured, L" -s \"Summary \\\"Details\\\"\" ") != NULL);
    CHECK(wcsstr(captured, L" -n 1004 -f 4321 -k 98765") != NULL);
    CHECK(wcsstr(captured, L" -p \"Pkg\\\"196\\\"\"") != NULL);
    CHECK(wcsstr(captured, L" -e \"C:\\Apps\\My \\\"App\\\"\\run.exe\"") != NULL);
    CHECK(wcsstr(captured, L" -u \"https://example.invalid/app196\"") != NULL);
    DeleteFileW(cap_path);

    /* ------------------------------------------------------------------ */
    /* 2. SdbShowApphelpDialog: severity 1 allow + NULL phProcess/exe     */
    /* ------------------------------------------------------------------ */
    wr_ptr(info, APPHELP_INFO_OFF_EXE_NAME, NULL);
    wr_u32(info, APPHELP_INFO_OFF_TI_EXE, ti_allow);
    wr_guid(info, APPHELP_INFO_OFF_GUID_DB, &db_allow_guid);
    BOOL one_b = TRUE;
    memcpy(pb_block, &one_b, sizeof(BOOL));

    CHECK(pSdbShowApphelpDialog(info, 0x8664u, NULL, pb_block) == TRUE);
    {
        BOOL got_b = TRUE;
        memcpy(&got_b, pb_block, sizeof(BOOL));
        CHECK(got_b == FALSE);
    }
    CHECK(wait_and_read_capture(cap_path, captured, 2048));
    CHECK(wcsstr(captured, L" -g {19610002-1111-2222-3333-444455556666} ") != NULL);
    CHECK(wcsstr(captured, L" -x {19620002-AAAA-BBBB-CCCC-DDDDEEEEFFFF} ") != NULL);
    CHECK(wcsstr(captured, L" -a \"FallbackApp\" -v \"ExeVendor\" -s \"\" -n 1004 -f 0 -k 0") != NULL);
    CHECK(wcsstr(captured, L" -p ") == NULL);
    CHECK(wcsstr(captured, L" -e ") == NULL);
    CHECK(wcsstr(captured, L" -u ") == NULL);
    DeleteFileW(cap_path);

    /* ------------------------------------------------------------------ */
    /* 3. SdbShowApphelpDialog: severity 7 silent (no UI launched)        */
    /* ------------------------------------------------------------------ */
    wr_u32(info, APPHELP_INFO_OFF_TI_EXE, ti_silent);
    wr_guid(info, APPHELP_INFO_OFF_GUID_DB, &db_silent_guid);
    memcpy(pb_block, &one_b, sizeof(BOOL));
    CHECK(pSdbShowApphelpDialog(info, 0, NULL, pb_block) == TRUE);
    {
        BOOL got_b = TRUE;
        memcpy(&got_b, pb_block, sizeof(BOOL));
        CHECK(got_b == FALSE);
    }
    Sleep(150);
    CHECK(GetFileAttributesW(cap_path) == INVALID_FILE_ATTRIBUTES);

    /* ------------------------------------------------------------------ */
    /* 4. SdbShowApphelpFromQuery: trAppHelp==0, bShowUI==FALSE, PATCH DB */
    /* ------------------------------------------------------------------ */
    BYTE qr_raw[SDBQUERYRESULT_SIZE + 4];
    memset(qr_raw, 0, sizeof(qr_raw));
    BYTE *qr = qr_raw + 1;

    memcpy(pb_block, &one_b, sizeof(BOOL));
    CHECK(pSdbShowApphelpFromQuery(NULL, NULL, qr, FALSE, pb_block) == TRUE);
    {
        BOOL got_b = TRUE;
        memcpy(&got_b, pb_block, sizeof(BOOL));
        CHECK(got_b == FALSE);
    }

    HANDLE hsdb_block = pSdbInitDatabaseEx(4u, NULL, 0);
    CHECK(hsdb_block != NULL);
    CHECK(pSdbOpenLocalDatabase(hsdb_block, sdb_block) == TRUE);
    HANDLE pdb_block = pSdbGetLocalPDB(hsdb_block);
    CHECK(pdb_block != NULL);
    DWORD tr_block = 0;
    CHECK(pSdbTagIDToTagRef(hsdb_block, pdb_block, ti_block, &tr_block) == TRUE);
    CHECK(tr_block != 0);

    wr_u32(qr, SDBQUERYRESULT_OFF_APPHELP, tr_block);
    memcpy(pb_block, &zero_b, sizeof(BOOL));
    CHECK(pSdbShowApphelpFromQuery(L"C:\\Apps\\q.exe", hsdb_block, qr, FALSE, pb_block) == TRUE);
    {
        BOOL got_b = FALSE;
        memcpy(&got_b, pb_block, sizeof(BOOL));
        CHECK(got_b == TRUE);
    }
    Sleep(150);
    CHECK(GetFileAttributesW(cap_path) == INVALID_FILE_ATTRIBUTES);

    /* Patch DB (GUID_PATCH_SDB) with bShowUI==TRUE preserves -n 4 (not 1004). */
    HANDLE hsdb_patch = pSdbInitDatabaseEx(4u, NULL, 0);
    CHECK(hsdb_patch != NULL);
    CHECK(pSdbOpenLocalDatabase(hsdb_patch, sdb_patch) == TRUE);
    HANDLE pdb_patch = pSdbGetLocalPDB(hsdb_patch);
    CHECK(pdb_patch != NULL);
    DWORD tr_patch = 0;
    CHECK(pSdbTagIDToTagRef(hsdb_patch, pdb_patch, ti_patch, &tr_patch) == TRUE);
    wr_u32(qr, SDBQUERYRESULT_OFF_APPHELP, tr_patch);
    memcpy(pb_block, &one_b, sizeof(BOOL));
    CHECK(pSdbShowApphelpFromQuery(L"C:\\Apps\\patch.exe", hsdb_patch, qr, TRUE, pb_block) == TRUE);
    {
        BOOL got_b = TRUE;
        memcpy(&got_b, pb_block, sizeof(BOOL));
        CHECK(got_b == FALSE);
    }
    CHECK(wait_and_read_capture(cap_path, captured, 2048));
    CHECK(wcsstr(captured, L" -g {22221111-1111-1111-1111-111111111111} ") != NULL);
    CHECK(wcsstr(captured, L" -x {19620004-AAAA-BBBB-CCCC-DDDDEEEEFFFF} ") != NULL);
    CHECK(wcsstr(captured, L" -a \"PatchApp\" -v \"PatchVendor\" -s \"PatchWarn\" -n 4 -f 0 -k 0") != NULL);
    CHECK(wcsstr(captured, L" -e \"C:\\Apps\\patch.exe\"") != NULL);
    DeleteFileW(cap_path);

    /* Invalid TAGREF -> FALSE, *pbBlock == FALSE. */
    wr_u32(qr, SDBQUERYRESULT_OFF_APPHELP, 0x1FFFFFFCu);
    memcpy(pb_block, &one_b, sizeof(BOOL));
    CHECK(pSdbShowApphelpFromQuery(L"C:\\Apps\\q.exe", hsdb_block, qr, TRUE, pb_block) == FALSE);
    {
        BOOL got_b = TRUE;
        memcpy(&got_b, pb_block, sizeof(BOOL));
        CHECK(got_b == FALSE);
    }

    /* ------------------------------------------------------------------ */
    /* 5. Missing pcaui.exe still computes *pbBlock; unknown GUID fails   */
    /* ------------------------------------------------------------------ */
    CHECK(SetEnvironmentVariableW(L"SystemRoot", missing_root));
    wr_ptr(info, APPHELP_INFO_OFF_EXE_NAME, NULL);
    wr_u32(info, APPHELP_INFO_OFF_TI_EXE, ti_block);
    wr_guid(info, APPHELP_INFO_OFF_GUID_DB, &db_block_guid);
    memcpy(pb_block, &zero_b, sizeof(BOOL));
    CHECK(pSdbShowApphelpDialog(info, 0, NULL, pb_block) == TRUE);
    {
        BOOL got_b = FALSE;
        memcpy(&got_b, pb_block, sizeof(BOOL));
        CHECK(got_b == TRUE);
    }

    wr_guid(info, APPHELP_INFO_OFF_GUID_DB, &db_unknown_guid);
    memcpy(ph_proc, &sentinel_h, sizeof(HANDLE));
    CHECK(pSdbShowApphelpDialog(info, 0, ph_proc, pb_block) == FALSE);
    {
        HANDLE got_h = NULL;
        memcpy(&got_h, ph_proc, sizeof(HANDLE));
        CHECK(got_h == sentinel_h);
    }

    /* ------------------------------------------------------------------ */
    /* 6. 0x4000 guard-page straddles and NULL pointer rejection          */
    /* ------------------------------------------------------------------ */
    BYTE *guard = (BYTE *)VirtualAlloc(NULL, 0x8000u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard != NULL);
    for (size_t i = 0; i < 8; ++i) {
        WCHAR ch = L'A';
        memcpy(guard + 0x4000u - 16u + i * 2u, &ch, sizeof(WCHAR));
    }
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard + 0x4000u, 0x4000u, PAGE_NOACCESS, &old_prot));

    CHECK(pSdbShowApphelpDialog(NULL, 0, NULL, pb_block) == FALSE);
    CHECK(pSdbShowApphelpDialog(info, 0, NULL, NULL) == FALSE);
    CHECK(pSdbShowApphelpDialog(guard + 0x4000u - 16u, 0, NULL, pb_block) == FALSE);
    CHECK(pSdbShowApphelpDialog(info, 0, (HANDLE *)(void *)(guard + 0x4000u - 4u), pb_block) == FALSE);
    CHECK(pSdbShowApphelpDialog(info, 0, NULL, (BOOL *)(void *)(guard + 0x4000u - 2u)) == FALSE);
    wr_guid(info, APPHELP_INFO_OFF_GUID_DB, &db_block_guid);
    wr_ptr(info, APPHELP_INFO_OFF_EXE_NAME, guard + 0x4000u - 4u);
    CHECK(pSdbShowApphelpDialog(info, 0, NULL, pb_block) == FALSE);

    CHECK(pSdbShowApphelpFromQuery(NULL, hsdb_block, NULL, FALSE, pb_block) == FALSE);
    CHECK(pSdbShowApphelpFromQuery(NULL, hsdb_block, qr, FALSE, NULL) == FALSE);
    CHECK(pSdbShowApphelpFromQuery(NULL, hsdb_block, guard + 0x4000u - 0x80u, FALSE, pb_block) == FALSE);
    CHECK(pSdbShowApphelpFromQuery(NULL, hsdb_block, qr, FALSE, (BOOL *)(void *)(guard + 0x4000u - 2u)) == FALSE);
    wr_u32(qr, SDBQUERYRESULT_OFF_APPHELP, tr_block);
    CHECK(pSdbShowApphelpFromQuery((LPCWSTR)(void *)(guard + 0x4000u - 4u), hsdb_block, qr, FALSE, pb_block) == FALSE);

    CHECK(VirtualFree(guard, 0, MEM_RELEASE));

    /* Cleanup */
    pSdbReleaseDatabase(hsdb_patch);
    pSdbReleaseDatabase(hsdb_block);
    CHECK(pSdbUnregisterDatabase(&db_block_guid) == TRUE);
    CHECK(pSdbUnregisterDatabase(&db_allow_guid) == TRUE);
    CHECK(pSdbUnregisterDatabase(&db_silent_guid) == TRUE);

    SetEnvironmentVariableW(L"APP196_CAPTURE_FILE", NULL);
    if (orig_sr_len > 0 && orig_sr_len < MAX_PATH) {
        SetEnvironmentVariableW(L"SystemRoot", orig_sysroot);
    } else {
        SetEnvironmentVariableW(L"SystemRoot", NULL);
    }

    Sleep(50);
    DeleteFileW(cap_path);
    DeleteFileW(sdb_block);
    DeleteFileW(sdb_allow);
    DeleteFileW(sdb_silent);
    DeleteFileW(sdb_patch);
    DeleteFileW(pcaui_exe);
    RemoveDirectoryW(sysroot);

    CHECK(FreeLibrary(app));
    puts("PASS zero_app196");
    return 0;
}
