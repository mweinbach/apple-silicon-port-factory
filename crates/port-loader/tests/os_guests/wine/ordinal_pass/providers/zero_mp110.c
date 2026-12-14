// Dynamic Win64 guest test for apphelp.dll MSI/NTVDM/AppCompatData/ModuleData
// exports (mp110.rs):
// - ApphelpFixMsiPackageExe
// - ApphelpGetMsiProperties
// - ApphelpGetNTVDMInfo
// - ApphelpCreateAppcompatData
// - ApphelpParseModuleData
// - ApphelpQueryModuleData
// - ApphelpQueryModuleDataEx
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define GET(mod, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p##name != NULL)

typedef BOOL  (WINAPI *ApphelpFixMsiPackageExeFn)(const GUID *, const GUID *, LPCWSTR, LPWSTR, DWORD *);
typedef BOOL  (WINAPI *ApphelpGetMsiPropertiesFn)(void *);
typedef BOOL  (WINAPI *ApphelpGetNTVDMInfoFn)(LPCWSTR, LPCWSTR, LPCWSTR, LPWSTR, void *, void *, HANDLE *, void *);
typedef BOOL  (WINAPI *ApphelpCreateAppcompatDataFn)(WORD, DWORD, void **, DWORD *, void **, DWORD *);
typedef BOOL  (WINAPI *ApphelpParseModuleDataFn)(LPCWSTR, const void *, SIZE_T, LPCWSTR, DWORD *, void *, DWORD *, const void *);
typedef BOOL  (WINAPI *ApphelpQueryModuleDataFn)(LPCWSTR, LPCWSTR, DWORD *, void *, DWORD *);
typedef BOOL  (WINAPI *ApphelpQueryModuleDataExFn)(LPCWSTR, const void *, SIZE_T, LPCWSTR, DWORD *, void *, DWORD *);

typedef BOOL  (WINAPI *SdbRegisterDatabaseFn)(LPCWSTR, DWORD);
typedef BOOL  (WINAPI *SdbUnregisterDatabaseFn)(const GUID *);
typedef BOOL  (WINAPI *SdbSetEntryFlagsFn)(const GUID *, DWORD);
typedef BOOL  (WINAPI *SdbSetPermLayerKeysFn)(LPCWSTR, LPCWSTR, BOOL);
typedef DWORD (WINAPI *SdbGetAppCompatDataSizeFn)(const void *);
typedef BOOL  (WINAPI *SdbQueryFlagInfoFn)(const void *, WORD, ULONGLONG, LPCWSTR *);
typedef BOOL  (WINAPI *SdbFreeFlagInfoFn)(void *);
typedef void  (WINAPI *SdbReleaseDatabaseFn)(HANDLE);

#define GUARD_STRIDE               0x4000u
#define SDBQUERYRESULT_SIZE        0x1C8u
#define SHIMDATA_WIN7_SIZE         1500u
#define MSI_PROPS_SIZE             0x38u
#define NTVDM_FLAGS_SIZE           0x20u
#define APPHELP_INFO_SIZE          0x58u

#define IMAGE_FILE_MACHINE_I386    0x014Cu
#define IMAGE_FILE_MACHINE_AMD64   0x8664u

#define TAG_DATABASE               0x7001u
#define TAG_LIBRARY                0x7002u
#define TAG_EXE                    0x7007u
#define TAG_LAYER                  0x700Bu
#define TAG_APPHELP                0x700Du
#define TAG_DATA                   0x700Fu
#define TAG_MSI_PACKAGE            0x7012u
#define TAG_FLAG                   0x7013u
#define TAG_MSI_CUSTOM_ACTION      0x7014u
#define TAG_FLAG_REF               0x7015u
#define TAG_STRINGTABLE            0x7801u
#define TAG_INDEXES                0x7802u
#define TAG_INDEX                  0x7803u

#define TAG_INDEX_TAG              0x3802u
#define TAG_INDEX_KEY              0x3803u

#define TAG_SIZE                   0x4001u
#define TAG_PROBLEMSEVERITY        0x4010u
#define TAG_HTMLHELPID             0x4015u
#define TAG_VALUETYPE              0x4018u
#define TAG_DATA_DWORD             0x4019u

#define TAG_FLAGS_NTVDM1           0x5009u
#define TAG_FLAGS_NTVDM2           0x500Au
#define TAG_FLAGS_NTVDM3           0x500Bu

#define TAG_NAME                   0x6001u
#define TAG_APP_NAME               0x6006u
#define TAG_COMMAND_LINE           0x6008u
#define TAG_DATA_STRING            0x601Eu
#define TAG_16BIT_MODULE_NAME      0x6020u

#define TAG_STRINGTABLE_ITEM       0x8801u
#define TAG_EXE_ID                 0x9004u
#define TAG_DATABASE_ID            0x9007u
#define TAG_INDEX_BITS             0x9801u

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

static void w_u16(Writer *w, WORD v)  { w_bytes(w, &v, 2); }
static void w_u32(Writer *w, DWORD v) { w_bytes(w, &v, 4); }
static void w_u64(Writer *w, ULONGLONG v) { w_bytes(w, &v, 8); }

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

static void w_wd(Writer *w, WORD tag, WORD v) { w_u16(w, tag); w_u16(w, v); }
static void w_dw(Writer *w, WORD tag, DWORD v) { w_u16(w, tag); w_u32(w, v); }
static void w_qw(Writer *w, WORD tag, ULONGLONG v) { w_u16(w, tag); w_u64(w, v); }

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

static void wr_u16(unsigned char *p, size_t off, uint16_t v) {
    memcpy(p + off, &v, sizeof(v));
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

static BYTE *read_existing_file(LPCWSTR path, DWORD *out_len) {
    *out_len = 0;
    HANDLE h = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return NULL;
    DWORD sz = GetFileSize(h, NULL);
    if (sz == INVALID_FILE_SIZE) {
        CloseHandle(h);
        return NULL;
    }
    BYTE *buf = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sz ? sz : 1);
    if (!buf) {
        CloseHandle(h);
        return NULL;
    }
    DWORD got = 0;
    BOOL ok = (sz == 0) || (ReadFile(h, buf, sz, &got, NULL) && got == sz);
    CloseHandle(h);
    if (!ok) {
        HeapFree(GetProcessHeap(), 0, buf);
        return NULL;
    }
    *out_len = sz;
    return buf;
}

static void fill_minimal_pe_amd64(BYTE *pe, size_t sz) {
    memset(pe, 0, sz);
    pe[0] = 'M';
    pe[1] = 'Z';
    wr_u32(pe, 60, 0x80u);
    memcpy(pe + 0x80, "PE\0\0", 4);
    wr_u16(pe, 0x84, IMAGE_FILE_MACHINE_AMD64);
    wr_u32(pe, 0x88, 0x60001234u);
    size_t opt = 0x80 + 24;
    wr_u16(pe, opt, 0x020Bu); // PE32+
    pe[opt + 2] = 14;
    pe[opt + 3] = 20;
    wr_u32(pe, opt + 64, 0x000155AAu);
}

static size_t build_msi_sdb(BYTE *out, size_t cap, const GUID *db_guid, const GUID *pkg_guid) {
    BYTE st_mem[1024], l1_mem[64], l2_mem[64], ca_mem[256], pkg_mem[512];
    BYTE db_mem[1024], idx1_mem[64], idx_all_mem[128];
    Writer st = { st_mem, 0, sizeof(st_mem) };
    Writer l1 = { l1_mem, 0, sizeof(l1_mem) };
    Writer l2 = { l2_mem, 0, sizeof(l2_mem) };
    Writer ca = { ca_mem, 0, sizeof(ca_mem) };
    Writer pkg = { pkg_mem, 0, sizeof(pkg_mem) };
    Writer db = { db_mem, 0, sizeof(db_mem) };
    Writer w = { out, 0, cap };

    DWORD s_dbname = add_st(&st, L"ZeroMp110MsiDb");
    DWORD s_ca     = add_st(&st, L"LaunchSetupAction");
    DWORD s_l1     = add_st(&st, L"WINXPSP3");
    DWORD s_l2     = add_st(&st, L"RUNASADMIN");

    w_dw(&l1, TAG_NAME, s_l1);
    w_dw(&l2, TAG_NAME, s_l2);

    w_dw(&ca, TAG_NAME, s_ca);
    w_list(&ca, TAG_LAYER, l1.buf, l1.len);
    w_list(&ca, TAG_LAYER, l2.buf, l2.len);

    w_bin(&pkg, TAG_EXE_ID, pkg_guid, sizeof(*pkg_guid));
    w_list(&pkg, TAG_MSI_CUSTOM_ACTION, ca.buf, ca.len);

    w_dw(&db, TAG_NAME, s_dbname);
    w_bin(&db, TAG_DATABASE_ID, db_guid, sizeof(*db_guid));
    DWORD pkg_rel = w_list(&db, TAG_MSI_PACKAGE, pkg.buf, pkg.len);

    // Measure index block length first
    Writer idx1 = { idx1_mem, 0, sizeof(idx1_mem) };
    Writer idx_all = { idx_all_mem, 0, sizeof(idx_all_mem) };
    BYTE bits[12];
    memset(bits, 0, sizeof(bits));
    w_wd(&idx1, TAG_INDEX_TAG, TAG_MSI_PACKAGE);
    w_wd(&idx1, TAG_INDEX_KEY, TAG_EXE_ID);
    w_bin(&idx1, TAG_INDEX_BITS, bits, sizeof(bits));
    w_list(&idx_all, TAG_INDEX, idx1.buf, idx1.len);

    DWORD db_start = (DWORD)(12 + 6 + idx_all.len + 6);
    DWORD pkg_off = db_start + pkg_rel;
    ULONGLONG gkey = guid_xor_key(pkg_guid);
    memcpy(bits, &gkey, 8);
    memcpy(bits + 8, &pkg_off, 4);

    idx1.len = 0;
    idx_all.len = 0;
    w_wd(&idx1, TAG_INDEX_TAG, TAG_MSI_PACKAGE);
    w_wd(&idx1, TAG_INDEX_KEY, TAG_EXE_ID);
    w_bin(&idx1, TAG_INDEX_BITS, bits, sizeof(bits));
    w_list(&idx_all, TAG_INDEX, idx1.buf, idx1.len);

    w_u32(&w, 2);
    w_u32(&w, 1);
    w_bytes(&w, "sdbf", 4);
    w_list(&w, TAG_INDEXES, idx_all.buf, idx_all.len);
    w_list(&w, TAG_DATABASE, db.buf, db.len);
    w_list(&w, TAG_STRINGTABLE, st.buf, st.len);
    return w.len;
}

static size_t build_sysmain_sdb(
    BYTE *out,
    size_t cap,
    const GUID *db_guid,
    const GUID *mod_guid,
    const GUID *dos_guid,
    const GUID *blk_guid,
    const GUID *inst_guid,
    DWORD mod_file_size,
    DWORD *out_mod_tagid
) {
    BYTE st_mem[2048], flag_mem[128], lib_mem[256];
    BYTE d1_mem[64], d2_mem[64], d3_mem[64], lmsi_mem[256], l256_mem[64];
    BYTE dm1_mem[64], dm2_mem[64], exemod_mem[256];
    BYTE lr256_mem[64], fref_mem[64], exedos_mem[256];
    BYTE ah_mem[64], exeblk_mem[256];
    BYTE lrmsi_mem[64], exeinst_mem[256];
    BYTE db_mem[2048];

    Writer st = { st_mem, 0, sizeof(st_mem) };
    Writer flag_def = { flag_mem, 0, sizeof(flag_mem) };
    Writer lib = { lib_mem, 0, sizeof(lib_mem) };
    Writer d1 = { d1_mem, 0, sizeof(d1_mem) };
    Writer d2 = { d2_mem, 0, sizeof(d2_mem) };
    Writer d3 = { d3_mem, 0, sizeof(d3_mem) };
    Writer lmsi = { lmsi_mem, 0, sizeof(lmsi_mem) };
    Writer l256 = { l256_mem, 0, sizeof(l256_mem) };
    Writer dm1 = { dm1_mem, 0, sizeof(dm1_mem) };
    Writer dm2 = { dm2_mem, 0, sizeof(dm2_mem) };
    Writer exemod = { exemod_mem, 0, sizeof(exemod_mem) };
    Writer lr256 = { lr256_mem, 0, sizeof(lr256_mem) };
    Writer fref = { fref_mem, 0, sizeof(fref_mem) };
    Writer exedos = { exedos_mem, 0, sizeof(exedos_mem) };
    Writer ah = { ah_mem, 0, sizeof(ah_mem) };
    Writer exeblk = { exeblk_mem, 0, sizeof(exeblk_mem) };
    Writer lrmsi = { lrmsi_mem, 0, sizeof(lrmsi_mem) };
    Writer exeinst = { exeinst_mem, 0, sizeof(exeinst_mem) };
    Writer db = { db_mem, 0, sizeof(db_mem) };
    Writer w = { out, 0, cap };

    DWORD s_dbname    = add_st(&st, L"ZeroMp110SysMain");
    DWORD s_layer_msi = add_st(&st, L"MSI_LAYER_110");
    DWORD s_layer_256 = add_st(&st, L"256COLOR");
    DWORD s_sf        = add_st(&st, L"SHIMFLAGS");
    DWORD s_sv        = add_st(&st, L"SHIMVERSIONNT");
    DWORD s_ssp       = add_st(&st, L"SHIMSERVICEPACKLEVEL");
    DWORD s_flag_name = add_st(&st, L"NTVDM_FLAG_110");
    DWORD s_flag_cmd  = add_st(&st, L"/ntvdm-arg=110");
    DWORD s_mod_name  = add_st(&st, L"zero_mp110_mod.exe");
    DWORD s_dtag      = add_st(&st, L"BuildTag");
    DWORD s_dstr      = add_st(&st, L"ZeroMp110Meta");
    DWORD s_dnum      = add_st(&st, L"BuildNum");
    DWORD s_dos_name  = add_st(&st, L"zero_mp110_dos.exe");
    DWORD s_mod16     = add_st(&st, L"DOSMOD16");
    DWORD s_blk_name  = add_st(&st, L"zero_mp110_blk.exe");
    DWORD s_blk_app   = add_st(&st, L"Blocked 16-bit Guest");
    DWORD s_inst_name = add_st(&st, L"InstallerDetectionSetupLayer.exe");

    w_dw(&flag_def, TAG_NAME, s_flag_name);
    w_qw(&flag_def, TAG_FLAGS_NTVDM1, 0x0000000400000011ULL);
    w_qw(&flag_def, TAG_FLAGS_NTVDM2, 0x0000000800000022ULL);
    w_qw(&flag_def, TAG_FLAGS_NTVDM3, 0x0000000000000033ULL);
    w_list(&lib, TAG_FLAG, flag_def.buf, flag_def.len);

    w_dw(&d1, TAG_NAME, s_sf);
    w_dw(&d1, TAG_VALUETYPE, REG_DWORD);
    w_dw(&d1, TAG_DATA_DWORD, 0x000000A5u);

    w_dw(&d2, TAG_NAME, s_sv);
    w_dw(&d2, TAG_VALUETYPE, REG_DWORD);
    w_dw(&d2, TAG_DATA_DWORD, 0x000001F5u);

    w_dw(&d3, TAG_NAME, s_ssp);
    w_dw(&d3, TAG_VALUETYPE, REG_DWORD);
    w_dw(&d3, TAG_DATA_DWORD, 3u);

    w_dw(&lmsi, TAG_NAME, s_layer_msi);
    w_list(&lmsi, TAG_DATA, d1.buf, d1.len);
    w_list(&lmsi, TAG_DATA, d2.buf, d2.len);
    w_list(&lmsi, TAG_DATA, d3.buf, d3.len);

    w_dw(&l256, TAG_NAME, s_layer_256);

    w_dw(&dm1, TAG_NAME, s_dtag);
    w_dw(&dm1, TAG_VALUETYPE, REG_SZ);
    w_dw(&dm1, TAG_DATA_STRING, s_dstr);

    w_dw(&dm2, TAG_NAME, s_dnum);
    w_dw(&dm2, TAG_VALUETYPE, REG_DWORD);
    w_dw(&dm2, TAG_DATA_DWORD, 0x11002233u);

    w_dw(&exemod, TAG_NAME, s_mod_name);
    w_dw(&exemod, TAG_SIZE, mod_file_size);
    w_bin(&exemod, TAG_EXE_ID, mod_guid, sizeof(*mod_guid));
    w_list(&exemod, TAG_DATA, dm1.buf, dm1.len);
    w_list(&exemod, TAG_DATA, dm2.buf, dm2.len);

    w_dw(&lr256, TAG_NAME, s_layer_256);
    w_dw(&fref, TAG_NAME, s_flag_name);
    w_dw(&fref, TAG_COMMAND_LINE, s_flag_cmd);
    w_dw(&exedos, TAG_NAME, s_dos_name);
    w_dw(&exedos, TAG_16BIT_MODULE_NAME, s_mod16);
    w_bin(&exedos, TAG_EXE_ID, dos_guid, sizeof(*dos_guid));
    w_list(&exedos, TAG_LAYER, lr256.buf, lr256.len);
    w_list(&exedos, TAG_FLAG_REF, fref.buf, fref.len);

    w_dw(&ah, TAG_PROBLEMSEVERITY, 2u);
    w_dw(&ah, TAG_HTMLHELPID, 7001u);
    w_dw(&exeblk, TAG_NAME, s_blk_name);
    w_dw(&exeblk, TAG_APP_NAME, s_blk_app);
    w_bin(&exeblk, TAG_EXE_ID, blk_guid, sizeof(*blk_guid));
    w_list(&exeblk, TAG_APPHELP, ah.buf, ah.len);

    w_dw(&lrmsi, TAG_NAME, s_layer_msi);
    w_dw(&exeinst, TAG_NAME, s_inst_name);
    w_bin(&exeinst, TAG_EXE_ID, inst_guid, sizeof(*inst_guid));
    w_list(&exeinst, TAG_LAYER, lrmsi.buf, lrmsi.len);

    w_dw(&db, TAG_NAME, s_dbname);
    w_bin(&db, TAG_DATABASE_ID, db_guid, sizeof(*db_guid));
    w_list(&db, TAG_LIBRARY, lib.buf, lib.len);
    w_list(&db, TAG_LAYER, lmsi.buf, lmsi.len);
    w_list(&db, TAG_LAYER, l256.buf, l256.len);
    DWORD mod_rel = w_list(&db, TAG_EXE, exemod.buf, exemod.len);
    w_list(&db, TAG_EXE, exedos.buf, exedos.len);
    w_list(&db, TAG_EXE, exeblk.buf, exeblk.len);
    w_list(&db, TAG_EXE, exeinst.buf, exeinst.len);

    w_u32(&w, 2);
    w_u32(&w, 1);
    w_bytes(&w, "sdbf", 4);
    w_list(&w, TAG_DATABASE, db.buf, db.len);
    w_list(&w, TAG_STRINGTABLE, st.buf, st.len);

    if (out_mod_tagid) {
        *out_mod_tagid = 12u + 6u + mod_rel;
    }
    return w.len;
}

int main(void) {
    HMODULE app = LoadLibraryW(L"apphelp.dll");
    CHECK(app != NULL);

    GET(app, ApphelpFixMsiPackageExeFn, ApphelpFixMsiPackageExe);
    GET(app, ApphelpGetMsiPropertiesFn, ApphelpGetMsiProperties);
    GET(app, ApphelpGetNTVDMInfoFn, ApphelpGetNTVDMInfo);
    GET(app, ApphelpCreateAppcompatDataFn, ApphelpCreateAppcompatData);
    GET(app, ApphelpParseModuleDataFn, ApphelpParseModuleData);
    GET(app, ApphelpQueryModuleDataFn, ApphelpQueryModuleData);
    GET(app, ApphelpQueryModuleDataExFn, ApphelpQueryModuleDataEx);

    GET(app, SdbRegisterDatabaseFn, SdbRegisterDatabase);
    GET(app, SdbUnregisterDatabaseFn, SdbUnregisterDatabase);
    GET(app, SdbSetEntryFlagsFn, SdbSetEntryFlags);
    GET(app, SdbSetPermLayerKeysFn, SdbSetPermLayerKeys);
    GET(app, SdbGetAppCompatDataSizeFn, SdbGetAppCompatDataSize);
    GET(app, SdbQueryFlagInfoFn, SdbQueryFlagInfo);
    GET(app, SdbFreeFlagInfoFn, SdbFreeFlagInfo);
    GET(app, SdbReleaseDatabaseFn, SdbReleaseDatabase);

    // Guard-page setup at 0x4000 stride (Apple Silicon 16 KB page boundary).
    BYTE *guard_pages = (BYTE *)VirtualAlloc(NULL, GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pages != NULL);
    BYTE *boundary = guard_pages + GUARD_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(boundary, GUARD_STRIDE, PAGE_NOACCESS, &old_prot));

    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, GUARD_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    memset(ro_page, 0x33, GUARD_STRIDE);
    CHECK(VirtualProtect(ro_page, GUARD_STRIDE, PAGE_READONLY, &old_prot));

    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 48);

    WCHAR msi_sdb_path[MAX_PATH];
    WCHAR mod_exe_path[MAX_PATH];
    WCHAR dos_exe_path[MAX_PATH];
    WCHAR blk_exe_path[MAX_PATH];
    WCHAR missing_exe_path[MAX_PATH];
    swprintf(msi_sdb_path, MAX_PATH, L"%lszero_mp110_msi.sdb", temp_dir);
    swprintf(mod_exe_path, MAX_PATH, L"%lszero_mp110_mod.exe", temp_dir);
    swprintf(dos_exe_path, MAX_PATH, L"%lszero_mp110_dos.exe", temp_dir);
    swprintf(blk_exe_path, MAX_PATH, L"%lszero_mp110_blk.exe", temp_dir);
    swprintf(missing_exe_path, MAX_PATH, L"%lszero_mp110_missing.exe", temp_dir);

    // Create sample guest executables
    BYTE pe_buf[4096];
    fill_minimal_pe_amd64(pe_buf, sizeof(pe_buf));
    CHECK(write_all(mod_exe_path, pe_buf, (DWORD)sizeof(pe_buf)));
    const char dos_stub[] = "MZ\x90\x00zero_mp110_dos16";
    const char blk_stub[] = "MZ\x90\x00zero_mp110_blk16";
    CHECK(write_all(dos_exe_path, dos_stub, (DWORD)(sizeof(dos_stub) - 1)));
    CHECK(write_all(blk_exe_path, blk_stub, (DWORD)(sizeof(blk_stub) - 1)));
    DeleteFileW(missing_exe_path);

    // Install temporary guest C:\Windows\AppPatch\sysmain.sdb (backup if pre-existing)
    WCHAR win_dir[MAX_PATH];
    DWORD wlen = GetSystemWindowsDirectoryW(win_dir, MAX_PATH);
    CHECK(wlen > 0 && wlen < MAX_PATH - 40);
    while (wlen > 0 && win_dir[wlen - 1] == L'\\') {
        win_dir[--wlen] = 0;
    }
    WCHAR apppatch_dir[MAX_PATH];
    WCHAR sysmain_path[MAX_PATH];
    swprintf(apppatch_dir, MAX_PATH, L"%ls\\AppPatch", win_dir);
    swprintf(sysmain_path, MAX_PATH, L"%ls\\sysmain.sdb", apppatch_dir);
    CreateDirectoryW(apppatch_dir, NULL);

    DWORD prev_sysmain_len = 0;
    BYTE *prev_sysmain = read_existing_file(sysmain_path, &prev_sysmain_len);

    static const GUID msi_db_guid = {
        0x11010001u, 0x1111u, 0x2222u, { 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0x01 }
    };
    static const GUID msi_pkg_guid = {
        0x11010002u, 0x1111u, 0x2222u, { 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0x02 }
    };
    static const GUID missing_guid = {
        0x11010003u, 0x0000u, 0x0000u, { 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x99 }
    };
    static const GUID sys_db_guid = {
        0x11010010u, 0x1234u, 0x5678u, { 0x9a, 0xbc, 0xde, 0xf0, 0x12, 0x34, 0x56, 0x10 }
    };
    static const GUID mod_guid = {
        0x11010011u, 0x1234u, 0x5678u, { 0x9a, 0xbc, 0xde, 0xf0, 0x12, 0x34, 0x56, 0x11 }
    };
    static const GUID dos_guid = {
        0x11010012u, 0x1234u, 0x5678u, { 0x9a, 0xbc, 0xde, 0xf0, 0x12, 0x34, 0x56, 0x12 }
    };
    static const GUID blk_guid = {
        0x11010013u, 0x1234u, 0x5678u, { 0x9a, 0xbc, 0xde, 0xf0, 0x12, 0x34, 0x56, 0x13 }
    };
    static const GUID inst_guid = {
        0x11010014u, 0x1234u, 0x5678u, { 0x9a, 0xbc, 0xde, 0xf0, 0x12, 0x34, 0x56, 0x14 }
    };

    BYTE msi_sdb_mem[4096];
    size_t msi_sdb_len = build_msi_sdb(msi_sdb_mem, sizeof(msi_sdb_mem), &msi_db_guid, &msi_pkg_guid);
    CHECK(msi_sdb_len > 64);
    CHECK(write_all(msi_sdb_path, msi_sdb_mem, (DWORD)msi_sdb_len));
    CHECK(pApphelpFixMsiPackageExe(NULL, &msi_pkg_guid, L"LaunchSetupAction", NULL, NULL) == FALSE);
    CHECK(pSdbRegisterDatabase(msi_sdb_path, 0) == TRUE);

    BYTE sysmain_mem[8192];
    DWORD mod_tagid = 0;
    size_t sysmain_len = build_sysmain_sdb(
        sysmain_mem, sizeof(sysmain_mem),
        &sys_db_guid, &mod_guid, &dos_guid, &blk_guid, &inst_guid,
        (DWORD)sizeof(pe_buf), &mod_tagid
    );
    CHECK(sysmain_len > 64 && mod_tagid != 0u);
    CHECK(write_all(sysmain_path, sysmain_mem, (DWORD)sysmain_len));

    // =========================================================================
    // 1. ApphelpFixMsiPackageExe: positives, errors, unaligned, guard pages
    // =========================================================================
    pSdbSetEntryFlags(&msi_pkg_guid, 0);
    CHECK(pApphelpFixMsiPackageExe(&msi_db_guid, NULL, L"LaunchSetupAction", NULL, NULL) == FALSE);
    CHECK(pApphelpFixMsiPackageExe(&msi_db_guid, &missing_guid, L"LaunchSetupAction", NULL, NULL) == FALSE);
    CHECK(pApphelpFixMsiPackageExe(&msi_db_guid, &msi_pkg_guid, L"NoSuchAction", NULL, NULL) == FALSE);

    // Unaligned GUIDs, unaligned cch, unaligned output buffer
    unsigned char u_guid_buf[40];
    memset(u_guid_buf, 0x44, sizeof(u_guid_buf));
    memcpy(u_guid_buf + 1, &msi_db_guid, 16);
    memcpy(u_guid_buf + 19, &msi_pkg_guid, 16);

    unsigned char u_cch_buf[12];
    memset(u_cch_buf, 0xAA, sizeof(u_cch_buf));
    wr_u32(u_cch_buf, 1, 0u);

    CHECK(pApphelpFixMsiPackageExe(
        (const GUID *)(u_guid_buf + 1),
        (const GUID *)(u_guid_buf + 19),
        L"launchsetupaction",
        NULL,
        (DWORD *)(u_cch_buf + 1)
    ) == TRUE);
    DWORD req_cch = rd_u32(u_cch_buf, 1);
    const WCHAR *expect_env = L"__COMPAT_LAYER=!WINXPSP3 RUNASADMIN";
    CHECK(req_cch == (DWORD)(wcslen(expect_env) + 2u));
    CHECK(u_cch_buf[0] == 0xAA && u_cch_buf[5] == 0xAA);

    unsigned char u_env_buf[256];
    memset(u_env_buf, 0x55, sizeof(u_env_buf));
    wr_u32(u_cch_buf, 1, req_cch);
    CHECK(pApphelpFixMsiPackageExe(
        (const GUID *)(u_guid_buf + 1),
        (const GUID *)(u_guid_buf + 19),
        L"LaunchSetupAction",
        (LPWSTR)(u_env_buf + 1),
        (DWORD *)(u_cch_buf + 1)
    ) == TRUE);
    CHECK(rd_u32(u_cch_buf, 1) == (DWORD)(wcslen(expect_env) + 1u));
    CHECK(u_env_buf[0] == 0x55 && u_env_buf[1 + req_cch * 2u] == 0x55);
    WCHAR env_copy[128];
    memset(env_copy, 0, sizeof(env_copy));
    memcpy(env_copy, u_env_buf + 1, req_cch * sizeof(WCHAR));
    CHECK(wcscmp(env_copy, expect_env) == 0);
    CHECK(env_copy[wcslen(expect_env)] == 0 && env_copy[wcslen(expect_env) + 1] == 0);

    // Disabled entry flag bit 0 blocks fix
    CHECK(pSdbSetEntryFlags(&msi_pkg_guid, 1u) == TRUE);
    CHECK(pApphelpFixMsiPackageExe(&msi_db_guid, &msi_pkg_guid, L"LaunchSetupAction", NULL, NULL) == FALSE);
    CHECK(pSdbSetEntryFlags(&msi_pkg_guid, 0u) == TRUE);

    // Guard-page checks (0x4000 stride)
    DWORD gd_cch = req_cch;
    CHECK(pApphelpFixMsiPackageExe((const GUID *)(boundary - 8), &msi_pkg_guid, L"LaunchSetupAction", NULL, NULL) == FALSE);
    CHECK(pApphelpFixMsiPackageExe(&msi_db_guid, (const GUID *)(boundary - 8), L"LaunchSetupAction", NULL, NULL) == FALSE);
    memset(boundary - 6, 'A', 6);
    CHECK(pApphelpFixMsiPackageExe(&msi_db_guid, &msi_pkg_guid, (LPCWSTR)(boundary - 6), NULL, NULL) == FALSE);
    CHECK(pApphelpFixMsiPackageExe(&msi_db_guid, &msi_pkg_guid, L"LaunchSetupAction", (LPWSTR)(boundary - 2), &gd_cch) == FALSE);
    CHECK(pApphelpFixMsiPackageExe(&msi_db_guid, &msi_pkg_guid, L"LaunchSetupAction", (LPWSTR)ro_page, &gd_cch) == FALSE);
    CHECK(pApphelpFixMsiPackageExe(&msi_db_guid, &msi_pkg_guid, L"LaunchSetupAction", NULL, (DWORD *)(boundary - 2)) == FALSE);

    // =========================================================================
    // 2. ApphelpGetMsiProperties: positives, errors, unaligned, guard pages
    // =========================================================================
    WCHAR msi_dummy_path[MAX_PATH];
    swprintf(msi_dummy_path, MAX_PATH, L"%lszero_mp110_pkg.msi", temp_dir);
    CHECK(pSdbSetPermLayerKeys(msi_dummy_path, L"~ MSI_LAYER_110", FALSE) == TRUE);

    // Invalid struct checks
    CHECK(pApphelpGetMsiProperties(NULL) == FALSE);
    unsigned char props_raw[MSI_PROPS_SIZE + 8];
    memset(props_raw, 0xEE, sizeof(props_raw));
    unsigned char *props = props_raw + 1; // unaligned!

    memset(props, 0, MSI_PROPS_SIZE);
    wr_u32(props, 0x00, 2u); // wrong version
    wr_u32(props, 0x04, MSI_PROPS_SIZE);
    CHECK(pApphelpGetMsiProperties(props) == FALSE);

    wr_u32(props, 0x00, 1u);
    wr_u32(props, 0x04, MSI_PROPS_SIZE - 4u); // wrong size
    CHECK(pApphelpGetMsiProperties(props) == FALSE);

    wr_u32(props, 0x04, MSI_PROPS_SIZE);
    CHECK(pApphelpGetMsiProperties(props) == FALSE); // NULL product/package codes

    const WCHAR *prod_code = L"{11111111-1111-1111-1111-111111111111}";
    const WCHAR *pkg_code  = L"{22222222-2222-2222-2222-222222222222}";
    wr_u64(props, 0x08, (uint64_t)(uintptr_t)prod_code);
    wr_u64(props, 0x10, (uint64_t)(uintptr_t)pkg_code);
    wr_u64(props, 0x18, (uint64_t)(uintptr_t)msi_dummy_path);
    wr_u32(props, 0x20, GetCurrentProcessId());
    CHECK(pApphelpGetMsiProperties(props) == TRUE);
    CHECK(props_raw[0] == 0xEE && props_raw[1 + MSI_PROPS_SIZE] == 0xEE);
    CHECK(rd_u32(props, 0x24) == 0x000000A5u);
    CHECK(rd_u32(props, 0x28) == 0x000001F5u);
    CHECK(rd_u32(props, 0x2C) == 0x000001F5u);
    CHECK(rd_u32(props, 0x30) == 3u);

    // Guard-page checks for ApphelpGetMsiProperties
    CHECK(pApphelpGetMsiProperties(boundary - 16) == FALSE);
    CHECK(pApphelpGetMsiProperties(ro_page) == FALSE);
    // The preceding short output-buffer probe may have stored a terminator.
    memset(boundary - 4, 'A', 4);
    wr_u64(props, 0x18, (uint64_t)(uintptr_t)(boundary - 4)); // unterminated across guard
    CHECK(pApphelpGetMsiProperties(props) == FALSE);
    CHECK(pSdbSetPermLayerKeys(msi_dummy_path, L"", FALSE) == TRUE);

    // =========================================================================
    // 3. ApphelpCreateAppcompatData: positives, errors, unaligned, guard pages
    // =========================================================================
    unsigned char u_ptr_buf[40];
    memset(u_ptr_buf, 0xCC, sizeof(u_ptr_buf));
    // Unaligned slots: qr_ptr @ +1, qr_sz @ +11, ac_ptr @ +17, ac_sz @ +27
    wr_u64(u_ptr_buf, 1, 0ULL);
    wr_u32(u_ptr_buf, 11, 0u);
    wr_u64(u_ptr_buf, 17, 0ULL);
    wr_u32(u_ptr_buf, 27, 0u);

    // Invalid flags (0x10) must not allocate or pack
    CHECK(pApphelpCreateAppcompatData(
        IMAGE_FILE_MACHINE_I386,
        0x10u,
        (void **)(u_ptr_buf + 1),
        (DWORD *)(u_ptr_buf + 11),
        (void **)(u_ptr_buf + 17),
        (DWORD *)(u_ptr_buf + 27)
    ) == TRUE);
    CHECK(rd_u64(u_ptr_buf, 1) == 0ULL && rd_u32(u_ptr_buf, 11) == 0u);
    CHECK(rd_u64(u_ptr_buf, 17) == 0ULL && rd_u32(u_ptr_buf, 27) == 0u);

    // Valid flag 0x1 -> resolves InstallerDetectionSetupLayer.exe + MSI_LAYER_110 and packs ShimData
    CHECK(pApphelpCreateAppcompatData(
        IMAGE_FILE_MACHINE_I386,
        0x1u,
        (void **)(u_ptr_buf + 1),
        (DWORD *)(u_ptr_buf + 11),
        (void **)(u_ptr_buf + 17),
        (DWORD *)(u_ptr_buf + 27)
    ) == TRUE);
    CHECK(u_ptr_buf[0] == 0xCC && u_ptr_buf[9] == 0xCC && u_ptr_buf[15] == 0xCC);
    unsigned char *created_qr = (unsigned char *)(uintptr_t)rd_u64(u_ptr_buf, 1);
    DWORD created_qr_sz = rd_u32(u_ptr_buf, 11);
    unsigned char *created_ac = (unsigned char *)(uintptr_t)rd_u64(u_ptr_buf, 17);
    DWORD created_ac_sz = rd_u32(u_ptr_buf, 27);
    CHECK(created_qr != NULL && created_qr_sz == SDBQUERYRESULT_SIZE);
    CHECK(created_ac != NULL && created_ac_sz == SHIMDATA_WIN7_SIZE);
    CHECK(pSdbGetAppCompatDataSize(created_ac) == SHIMDATA_WIN7_SIZE);
    CHECK(rd_u32(created_qr, 0xA8) == 1u); // dwExeCount
    CHECK(rd_u32(created_qr, 0xAC) == 1u); // dwLayerCount

    // In-place ShimData reuse: pointer identity preserved and Query repacked
    void *reuse_qr_ptr = created_qr;
    DWORD reuse_qr_sz = created_qr_sz;
    void *reuse_ac_ptr = created_ac;
    DWORD reuse_ac_sz = created_ac_sz;
    wr_u32(created_ac, 528 + 0xA8, 77u);
    CHECK(pApphelpCreateAppcompatData(
        IMAGE_FILE_MACHINE_I386,
        0u,
        &reuse_qr_ptr,
        &reuse_qr_sz,
        &reuse_ac_ptr,
        &reuse_ac_sz
    ) == TRUE);
    CHECK(reuse_ac_ptr == created_ac && reuse_ac_sz == SHIMDATA_WIN7_SIZE);
    CHECK(rd_u32(created_ac, 528 + 0xA8) == 1u);

    // Caller-supplied ShimData with wrong size or corrupt magic fails pack cleanly
    wr_u32(created_ac, 528 + 0xA8, 88u);
    DWORD bad_ac_sz = SHIMDATA_WIN7_SIZE - 4u;
    CHECK(pApphelpCreateAppcompatData(
        IMAGE_FILE_MACHINE_I386,
        0u,
        &reuse_qr_ptr,
        &reuse_qr_sz,
        &reuse_ac_ptr,
        &bad_ac_sz
    ) == TRUE);
    CHECK(reuse_ac_ptr == created_ac && bad_ac_sz == SHIMDATA_WIN7_SIZE - 4u);
    CHECK(rd_u32(created_ac, 528 + 0xA8) == 88u);

    wr_u32(created_ac, 524, 0x12345678u);
    reuse_ac_sz = SHIMDATA_WIN7_SIZE;
    CHECK(pApphelpCreateAppcompatData(
        IMAGE_FILE_MACHINE_I386,
        0u,
        &reuse_qr_ptr,
        &reuse_qr_sz,
        &reuse_ac_ptr,
        &reuse_ac_sz
    ) == TRUE);
    CHECK(reuse_ac_ptr == created_ac && reuse_ac_sz == SHIMDATA_WIN7_SIZE);
    CHECK(rd_u32(created_ac, 528 + 0xA8) == 88u);

    CHECK(HeapFree(GetProcessHeap(), 0, created_qr));
    CHECK(HeapFree(GetProcessHeap(), 0, created_ac));

    // Size validation & NULL parameter retail-TRUE paths
    {
        unsigned char bad_qr_buf[SDBQUERYRESULT_SIZE];
        memset(bad_qr_buf, 0x5A, sizeof(bad_qr_buf));
        void *p_qr = bad_qr_buf;
        DWORD s_qr = SDBQUERYRESULT_SIZE - 4u;
        void *p_ac = NULL;
        DWORD s_ac = 0u;
        CHECK(pApphelpCreateAppcompatData(IMAGE_FILE_MACHINE_I386, 0x1u, NULL, &s_qr, &p_ac, &s_ac) == TRUE);
        CHECK(pApphelpCreateAppcompatData(IMAGE_FILE_MACHINE_I386, 0x1u, &p_qr, NULL, &p_ac, &s_ac) == TRUE);
        CHECK(pApphelpCreateAppcompatData(IMAGE_FILE_MACHINE_I386, 0x1u, &p_qr, &s_qr, &p_ac, &s_ac) == TRUE);
        CHECK(p_qr == bad_qr_buf && s_qr == SDBQUERYRESULT_SIZE - 4u && p_ac == NULL && s_ac == 0u);
        CHECK(bad_qr_buf[0] == 0x5A && bad_qr_buf[0xA8] == 0x5A);

        s_qr = SDBQUERYRESULT_SIZE + 4u;
        CHECK(pApphelpCreateAppcompatData(IMAGE_FILE_MACHINE_I386, 0x1u, &p_qr, &s_qr, &p_ac, &s_ac) == TRUE);
        CHECK(p_ac == NULL && s_ac == 0u && bad_qr_buf[0xA8] == 0x5A);

        // Overlapping qr_ptr / qr_sz slots must not allocate or corrupt storage
        unsigned char ov_qr[16];
        memset(ov_qr, 0, sizeof(ov_qr));
        CHECK(pApphelpCreateAppcompatData(
            IMAGE_FILE_MACHINE_I386,
            0x1u,
            (void **)ov_qr,
            (DWORD *)(ov_qr + 4),
            &p_ac,
            &s_ac
        ) == TRUE);
        CHECK(rd_u64(ov_qr, 0) == 0ULL && rd_u64(ov_qr, 8) == 0ULL && p_ac == NULL);

        // Overlapping ac_ptr / ac_sz slots skip pack cleanly while keeping QR owned by caller
        unsigned char ov_ac[16];
        memset(ov_ac, 0xCC, sizeof(ov_ac));
        p_qr = NULL;
        s_qr = 0u;
        CHECK(pApphelpCreateAppcompatData(
            IMAGE_FILE_MACHINE_I386,
            0x1u,
            &p_qr,
            &s_qr,
            (void **)ov_ac,
            (DWORD *)(ov_ac + 4)
        ) == TRUE);
        CHECK(p_qr != NULL && s_qr == SDBQUERYRESULT_SIZE);
        CHECK(rd_u32((const unsigned char *)p_qr, 0xA8) == 1u);
        CHECK(ov_ac[0] == 0xCC && ov_ac[7] == 0xCC && ov_ac[15] == 0xCC);
        CHECK(HeapFree(GetProcessHeap(), 0, p_qr));

        // Aliased ac_ptr == qr_ptr must not overwrite or leak freshly allocated QR
        p_qr = NULL;
        s_qr = 0u;
        s_ac = 0x5555u;
        CHECK(pApphelpCreateAppcompatData(IMAGE_FILE_MACHINE_I386, 0x1u, &p_qr, &s_qr, &p_qr, &s_ac) == TRUE);
        CHECK(p_qr != NULL && s_qr == SDBQUERYRESULT_SIZE && s_ac == 0x5555u);
        CHECK(rd_u32((const unsigned char *)p_qr, 0xA8) == 1u);
        CHECK(HeapFree(GetProcessHeap(), 0, p_qr));

        // Pack failures (NULL / read-only / guard-page ac outputs) keep QR owned and freeable
        p_qr = NULL;
        s_qr = 0u;
        s_ac = 0xCAFEBABEu;
        CHECK(pApphelpCreateAppcompatData(IMAGE_FILE_MACHINE_I386, 0x1u, &p_qr, &s_qr, NULL, &s_ac) == TRUE);
        CHECK(p_qr != NULL && s_qr == SDBQUERYRESULT_SIZE && s_ac == 0xCAFEBABEu);
        CHECK(HeapFree(GetProcessHeap(), 0, p_qr));

        p_qr = NULL;
        s_qr = 0u;
        p_ac = NULL;
        CHECK(pApphelpCreateAppcompatData(IMAGE_FILE_MACHINE_I386, 0x1u, &p_qr, &s_qr, &p_ac, (DWORD *)ro_page) == TRUE);
        CHECK(p_qr != NULL && s_qr == SDBQUERYRESULT_SIZE && p_ac == NULL);
        CHECK(HeapFree(GetProcessHeap(), 0, p_qr));

        // Read-only QR slots & buffer: flags == 0 packs from RO; flags != 0 & alloc path do not fault
        BYTE *ro_ac_page = (BYTE *)VirtualAlloc(NULL, GUARD_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ro_ac_page != NULL);
        memset(ro_ac_page, 0, GUARD_STRIDE);
        wr_u32(ro_ac_page + 128, 0x00, mod_tagid);
        wr_u32(ro_ac_page + 128, 0xA8, 1u);
        wr_u64(ro_ac_page, 64, (uint64_t)(uintptr_t)(ro_ac_page + 128));
        wr_u32(ro_ac_page, 80, SDBQUERYRESULT_SIZE);
        CHECK(VirtualProtect(ro_ac_page, GUARD_STRIDE, PAGE_READONLY, &old_prot));

        p_ac = NULL;
        s_ac = 0u;
        CHECK(pApphelpCreateAppcompatData(IMAGE_FILE_MACHINE_I386, 0x1u, (void **)ro_ac_page, (DWORD *)(ro_ac_page + 16), &p_ac, &s_ac) == TRUE);
        CHECK(p_ac == NULL && s_ac == 0u);

        CHECK(pApphelpCreateAppcompatData(IMAGE_FILE_MACHINE_I386, 0u, (void **)(ro_ac_page + 64), (DWORD *)(ro_ac_page + 80), &p_ac, &s_ac) == TRUE);
        CHECK(p_ac != NULL && s_ac == SHIMDATA_WIN7_SIZE);
        CHECK(HeapFree(GetProcessHeap(), 0, p_ac));

        p_ac = NULL;
        s_ac = 0u;
        CHECK(pApphelpCreateAppcompatData(IMAGE_FILE_MACHINE_I386, 0x1u, (void **)(ro_ac_page + 64), (DWORD *)(ro_ac_page + 80), &p_ac, &s_ac) == TRUE);
        CHECK(p_ac == NULL && s_ac == 0u);
        CHECK(VirtualFree(ro_ac_page, 0, MEM_RELEASE));
    }

    // Guard-page checks (must not fault)
    void *gd_qr = boundary - 100;
    DWORD gd_qr_sz = SDBQUERYRESULT_SIZE;
    void *gd_ac = NULL;
    DWORD gd_ac_sz = 0;
    CHECK(pApphelpCreateAppcompatData(IMAGE_FILE_MACHINE_I386, 0x1u, (void **)(boundary - 4), &gd_qr_sz, &gd_ac, &gd_ac_sz) == TRUE);
    CHECK(pApphelpCreateAppcompatData(IMAGE_FILE_MACHINE_I386, 0x1u, &gd_qr, &gd_qr_sz, &gd_ac, &gd_ac_sz) == TRUE);
    CHECK(gd_ac == NULL && gd_ac_sz == 0u);

    // =========================================================================
    // 4. ApphelpQueryModuleData / ApphelpQueryModuleDataEx / ApphelpParseModuleData
    // =========================================================================
    unsigned char u_qbuf[128];
    memset(u_qbuf, 0x77, sizeof(u_qbuf));
    // ty @ +1, cb @ +7, data @ +13
    wr_u32(u_qbuf, 1, 0u);
    wr_u32(u_qbuf, 7, 4u);
    wr_u32(u_qbuf, 13, 0u);

    // Negative: missing module / missing data name / NULL module
    CHECK(pApphelpQueryModuleData(NULL, L"BuildNum", (DWORD *)(u_qbuf + 1), u_qbuf + 13, (DWORD *)(u_qbuf + 7)) == FALSE);
    CHECK(pApphelpQueryModuleData(missing_exe_path, L"BuildNum", (DWORD *)(u_qbuf + 1), u_qbuf + 13, (DWORD *)(u_qbuf + 7)) == FALSE);
    CHECK(pApphelpQueryModuleData(mod_exe_path, L"NoSuchKey", (DWORD *)(u_qbuf + 1), u_qbuf + 13, (DWORD *)(u_qbuf + 7)) == FALSE);

    // Positive: ApphelpQueryModuleData (unaligned outputs)
    wr_u32(u_qbuf, 7, 4u);
    CHECK(pApphelpQueryModuleData(
        mod_exe_path,
        L"BuildNum",
        (DWORD *)(u_qbuf + 1),
        u_qbuf + 13,
        (DWORD *)(u_qbuf + 7)
    ) == TRUE);
    CHECK(rd_u32(u_qbuf, 1) == REG_DWORD);
    CHECK(rd_u32(u_qbuf, 7) == 4u);
    CHECK(rd_u32(u_qbuf, 13) == 0x11002233u);
    CHECK(u_qbuf[0] == 0x77 && u_qbuf[5] == 0x77 && u_qbuf[17] == 0x77);

    // Positive: ApphelpQueryModuleDataEx with mapped view + short-buffer size query
    DWORD req_str_cb = 0;
    DWORD got_ty = 0;
    CHECK(pApphelpQueryModuleDataEx(
        mod_exe_path, pe_buf, sizeof(pe_buf),
        L"BuildTag", &got_ty, NULL, &req_str_cb
    ) == FALSE);
    CHECK(req_str_cb == (DWORD)((wcslen(L"ZeroMp110Meta") + 1u) * sizeof(WCHAR)));
    wr_u32(u_qbuf, 7, req_str_cb);
    CHECK(pApphelpQueryModuleDataEx(
        mod_exe_path, pe_buf, sizeof(pe_buf),
        L"BuildTag", (DWORD *)(u_qbuf + 1), u_qbuf + 13, (DWORD *)(u_qbuf + 7)
    ) == TRUE);
    CHECK(rd_u32(u_qbuf, 1) == REG_SZ);
    WCHAR tag_copy[32];
    memset(tag_copy, 0, sizeof(tag_copy));
    memcpy(tag_copy, u_qbuf + 13, req_str_cb);
    CHECK(wcscmp(tag_copy, L"ZeroMp110Meta") == 0);

    // Positive + negative: ApphelpParseModuleData with unaligned SDBQUERYRESULT
    unsigned char qr_mod_raw[SDBQUERYRESULT_SIZE + 4];
    memset(qr_mod_raw, 0xBB, sizeof(qr_mod_raw));
    unsigned char *qr_mod = qr_mod_raw + 1;
    memset(qr_mod, 0, SDBQUERYRESULT_SIZE);
    // Empty qr fails
    wr_u32(u_qbuf, 7, 4u);
    CHECK(pApphelpParseModuleData(mod_exe_path, NULL, 0, L"BuildNum", (DWORD *)(u_qbuf + 1), u_qbuf + 13, (DWORD *)(u_qbuf + 7), qr_mod) == FALSE);
    CHECK(pApphelpParseModuleData(mod_exe_path, NULL, 0, L"BuildNum", (DWORD *)(u_qbuf + 1), u_qbuf + 13, (DWORD *)(u_qbuf + 7), NULL) == FALSE);

    wr_u32(qr_mod, 0x00, mod_tagid);
    wr_u32(qr_mod, 0xA8, 1u);
    wr_u32(u_qbuf, 1, 0u);
    wr_u32(u_qbuf, 7, 4u);
    wr_u32(u_qbuf, 13, 0u);
    CHECK(pApphelpParseModuleData(
        mod_exe_path, pe_buf, sizeof(pe_buf),
        L"BuildNum", (DWORD *)(u_qbuf + 1), u_qbuf + 13, (DWORD *)(u_qbuf + 7), qr_mod
    ) == TRUE);
    CHECK(rd_u32(u_qbuf, 1) == REG_DWORD && rd_u32(u_qbuf, 13) == 0x11002233u);

    // Guard-page checks for Parse/QueryModuleData[Ex]
    DWORD gd_sz = 32;
    CHECK(pApphelpQueryModuleData((LPCWSTR)(boundary - 4), L"BuildNum", &got_ty, u_qbuf + 13, &gd_sz) == FALSE);
    CHECK(pApphelpQueryModuleDataEx(mod_exe_path, boundary - 16, 4096, L"BuildNum", &got_ty, u_qbuf + 13, &gd_sz) == FALSE);
    CHECK(pApphelpQueryModuleData(mod_exe_path, L"BuildNum", &got_ty, boundary - 2, &gd_sz) == FALSE);
    CHECK(pApphelpQueryModuleData(mod_exe_path, L"BuildNum", &got_ty, ro_page, &gd_sz) == FALSE);
    CHECK(pApphelpParseModuleData(mod_exe_path, NULL, 0, L"BuildNum", &got_ty, u_qbuf + 13, &gd_sz, boundary - 100) == FALSE);

    // =========================================================================
    // 5. ApphelpGetNTVDMInfo: positives, hardblock, unaligned, guard pages
    // =========================================================================
    WCHAR nt_dos_path[MAX_PATH + 8];
    swprintf(nt_dos_path, MAX_PATH + 8, L"\\??\\%ls", dos_exe_path);

    unsigned char u_layer[520];
    unsigned char u_flags[NTVDM_FLAGS_SIZE + 8];
    unsigned char u_ah[APPHELP_INFO_SIZE + 8];
    unsigned char u_hsdb[16];
    unsigned char u_qr[SDBQUERYRESULT_SIZE + 8];
    memset(u_layer, 0x99, sizeof(u_layer));
    memset(u_flags, 0x88, sizeof(u_flags));
    memset(u_ah,    0x66, sizeof(u_ah));
    memset(u_hsdb,  0x44, sizeof(u_hsdb));
    memset(u_qr,    0x22, sizeof(u_qr));

    CHECK(pApphelpGetNTVDMInfo(
        nt_dos_path,
        L"DOSMOD16",
        NULL,
        (LPWSTR)(u_layer + 1),
        u_flags + 1,
        u_ah + 1,
        (HANDLE *)(u_hsdb + 1),
        u_qr + 1
    ) == TRUE);

    CHECK(u_flags[0] == 0x88 && u_flags[1 + NTVDM_FLAGS_SIZE] == 0x88);
    CHECK(u_ah[0] == 0x66 && u_ah[1 + APPHELP_INFO_SIZE] == 0x66);
    CHECK(u_hsdb[0] == 0x44 && u_hsdb[9] == 0x44);
    CHECK(u_qr[0] == 0x22 && u_qr[1 + SDBQUERYRESULT_SIZE] == 0x22);

    WCHAR layer_copy[256];
    memset(layer_copy, 0, sizeof(layer_copy));
    memcpy(layer_copy, u_layer + 1, 20);
    CHECK(wcscmp(layer_copy, L"256COLOR ") == 0);

    CHECK(rd_u32(u_flags + 1, 0x00) == 0x00000011u);
    CHECK(rd_u32(u_flags + 1, 0x04) == 0x00000006u); // 0x4 | 0x2 (256COLOR)
    CHECK(rd_u32(u_flags + 1, 0x08) == 0x00000022u);
    CHECK(rd_u32(u_flags + 1, 0x0C) == 0x00000008u);
    CHECK(rd_u32(u_flags + 1, 0x10) == 0x00000033u);

    void *flag_info = (void *)(uintptr_t)rd_u64(u_flags + 1, 0x18);
    CHECK(flag_info != NULL);
    LPCWSTR flag_cmd = NULL;
    CHECK(pSdbQueryFlagInfo(flag_info, TAG_FLAGS_NTVDM1, 0x0000000400000011ULL, &flag_cmd) == TRUE);
    CHECK(flag_cmd != NULL && wcscmp(flag_cmd, L"/ntvdm-arg=110") == 0);
    CHECK(pSdbFreeFlagInfo(flag_info) == TRUE);

    HANDLE out_hsdb = (HANDLE)(uintptr_t)rd_u64(u_hsdb, 1);
    CHECK(out_hsdb != NULL);
    CHECK(rd_u32(u_qr + 1, 0xA8) == 1u);
    CHECK(rd_u32(u_qr + 1, 0xAC) == 1u);
    pSdbReleaseDatabase(out_hsdb);

    // Hardblock severity=2 with entry flag 0x4 -> returns FALSE, ah+4 == 2
    CHECK(pSdbSetEntryFlags(&blk_guid, 0x4u) == TRUE);
    memset(u_ah, 0x66, sizeof(u_ah));
    CHECK(pApphelpGetNTVDMInfo(blk_exe_path, NULL, NULL, NULL, NULL, u_ah + 1, NULL, NULL) == FALSE);
    CHECK(rd_u32(u_ah + 1, 0x04) == 2u);
    CHECK(pSdbSetEntryFlags(&blk_guid, 0u) == TRUE);

    // Guard-page checks for ApphelpGetNTVDMInfo
    CHECK(pApphelpGetNTVDMInfo((LPCWSTR)(boundary - 4), NULL, NULL, NULL, NULL, NULL, NULL, NULL) == FALSE);
    CHECK(pApphelpGetNTVDMInfo(dos_exe_path, (LPCWSTR)(boundary - 4), NULL, NULL, NULL, NULL, NULL, NULL) == FALSE);
    CHECK(pApphelpGetNTVDMInfo(dos_exe_path, NULL, (LPCWSTR)(boundary - 4), NULL, NULL, NULL, NULL, NULL) == FALSE);
    CHECK(pApphelpGetNTVDMInfo(dos_exe_path, NULL, NULL, (LPWSTR)boundary, NULL, NULL, NULL, NULL) == FALSE);
    CHECK(pApphelpGetNTVDMInfo(dos_exe_path, NULL, NULL, NULL, boundary - 16, NULL, NULL, NULL) == FALSE);
    CHECK(pApphelpGetNTVDMInfo(dos_exe_path, NULL, NULL, NULL, NULL, boundary - 16, NULL, NULL) == FALSE);
    CHECK(pApphelpGetNTVDMInfo(dos_exe_path, NULL, NULL, NULL, NULL, NULL, (HANDLE *)(boundary - 4), NULL) == FALSE);
    CHECK(pApphelpGetNTVDMInfo(dos_exe_path, NULL, NULL, NULL, NULL, NULL, NULL, boundary - 100) == FALSE);
    CHECK(pApphelpGetNTVDMInfo(dos_exe_path, NULL, NULL, NULL, ro_page, NULL, NULL, NULL) == FALSE);

    // Cleanup guest files & registry
    CHECK(pSdbUnregisterDatabase(&msi_db_guid) == TRUE);
    if (prev_sysmain) {
        CHECK(write_all(sysmain_path, prev_sysmain, prev_sysmain_len));
        HeapFree(GetProcessHeap(), 0, prev_sysmain);
    } else {
        DeleteFileW(sysmain_path);
    }
    DeleteFileW(msi_sdb_path);
    DeleteFileW(mod_exe_path);
    DeleteFileW(dos_exe_path);
    DeleteFileW(blk_exe_path);

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(guard_pages, 0, MEM_RELEASE));
    CHECK(FreeLibrary(app));

    puts("PASS zero_mp110");
    return 0;
}
