// Dynamic Win64 guest test for apphelp.dll Sdb* database index, local DB,
// resolution, query, MSI index/transform, and local matching helpers (sdb52).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define GET(mod, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p##name != NULL)

typedef HANDLE (WINAPI *SdbInitDatabaseExFn)(DWORD, LPCWSTR, WORD);
typedef void   (WINAPI *SdbSetImageTypeFn)(HANDLE, WORD);
typedef BOOL   (WINAPI *SdbOpenLocalDatabaseFn)(HANDLE, LPCWSTR);
typedef BOOL   (WINAPI *SdbCloseLocalDatabaseFn)(HANDLE);
typedef HANDLE (WINAPI *SdbGetLocalPDBFn)(HANDLE);
typedef DWORD  (WINAPI *SdbResolveDatabaseFn)(HANDLE, const GUID *, DWORD *, LPWSTR, DWORD);
typedef BOOL   (WINAPI *SdbOpenDbFromGuidFn)(const GUID *, WORD, HANDLE *, HANDLE *);
typedef BOOL   (WINAPI *SdbGetNthUserSdbFn)(HANDLE, LPCWSTR, BOOL, DWORD *, GUID *);
typedef BOOL   (WINAPI *SdbAddLayerTagRefToQueryFn)(HANDLE, void *, LPCWSTR);
typedef DWORD  (WINAPI *SdbGetNamedLayerFn)(HANDLE, DWORD);
typedef DWORD  (WINAPI *SdbBuildCompatEnvVariablesFn)(HANDLE, const void *, DWORD, SIZE_T, LPWSTR, DWORD, DWORD *);
typedef BOOL   (WINAPI *SdbGetDllPathFn)(HANDLE, DWORD, LPWSTR, DWORD);
typedef BOOL   (WINAPI *SdbQueryBlockUpgradeFn)(HANDLE, const void *, BOOL *);
typedef BOOL   (WINAPI *SdbQueryReinstallUpgradeFn)(HANDLE, const void *, BOOL *);
typedef BOOL   (WINAPI *SdbQueryContextFn)(HANDLE, const void *, WORD, GUID *, DWORD *);
typedef BOOL   (WINAPI *SdbQueryNameFn)(HANDLE, LPCWSTR, void *);
typedef DWORD  (WINAPI *SdbGetDatabaseMatchFn)(HANDLE, LPCWSTR, HANDLE, const void *, SIZE_T);
typedef DWORD  (WINAPI *SdbFindFirstMsiPackageFn)(HANDLE, const GUID *, LPCWSTR, void *);
typedef DWORD  (WINAPI *SdbFindFirstMsiPackage_StrFn)(HANDLE, LPCWSTR, LPCWSTR, void *);
typedef DWORD  (WINAPI *SdbFindNextMsiPackageFn)(HANDLE, void *);
typedef BOOL   (WINAPI *SdbGetMsiPackageInformationFn)(HANDLE, DWORD, void *);
typedef DWORD  (WINAPI *SdbEnumMsiTransformsFn)(HANDLE, DWORD, DWORD *, DWORD *);
typedef BOOL   (WINAPI *SdbReadMsiTransformInfoFn)(HANDLE, DWORD, void *);
typedef BOOL   (WINAPI *SdbCreateMsiTransformFileFn)(HANDLE, LPCWSTR, const void *);

typedef void   (WINAPI *SdbReleaseDatabaseFn)(HANDLE);
typedef BOOL   (WINAPI *SdbGetDatabaseIDFn)(HANDLE, GUID *);
typedef DWORD  (WINAPI *SdbFindFirstTagRefFn)(HANDLE, DWORD, WORD);
typedef DWORD  (WINAPI *SdbFindNextTagRefFn)(HANDLE, DWORD, DWORD);
typedef BOOL   (WINAPI *SdbIsTagrefFromMainDBFn)(DWORD);
typedef BOOL   (WINAPI *SdbIsTagrefFromLocalDBFn)(DWORD);
typedef BOOL   (WINAPI *SdbRegisterDatabaseFn)(LPCWSTR, DWORD);
typedef BOOL   (WINAPI *SdbUnregisterDatabaseFn)(const GUID *);

typedef LSTATUS (WINAPI *RegCreateKeyExWFn)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LSTATUS (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *RegDeleteKeyWFn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *RegCloseKeyFn)(HKEY);

typedef struct {
    DWORD atrExes[16];
    DWORD adwExeFlags[16];
    DWORD atrLayers[8];
    DWORD dwLayerFlags;
    DWORD trApphelp;
    DWORD dwExeCount;
    DWORD dwLayerCount;
    GUID  guidID;
    DWORD dwFlags;
    DWORD dwCustomSDBMap;
    GUID  rgGuidDB[16];
} SdbQueryResult;
_Static_assert(sizeof(SdbQueryResult) == 456, "SDBQUERYRESULT size");

typedef struct {
    GUID  guidID;
    GUID  guidPackageID;
    GUID  guidDB;
    DWORD dwFlags;
} MsiPackageInfo;
_Static_assert(sizeof(MsiPackageInfo) == 52, "MSI_PACKAGE_INFO size");

typedef struct {
    LPCWSTR lpszTransformName;
    DWORD   trTransform;
    DWORD   trFile;
} MsiTransformInfo;
_Static_assert(sizeof(MsiTransformInfo) == 16, "MSI_TRANSFORM_INFO size");

#define TAG_DATABASE              0x7001u
#define TAG_LIBRARY               0x7002u
#define TAG_SHIM                  0x7004u
#define TAG_EXE                   0x7007u
#define TAG_SHIM_REF              0x7009u
#define TAG_LAYER                 0x700Bu
#define TAG_FILE                  0x700Cu
#define TAG_APPHELP               0x700Du
#define TAG_MSI_TRANSFORM         0x7010u
#define TAG_MSI_TRANSFORM_REF     0x7011u
#define TAG_MSI_PACKAGE           0x7012u
#define TAG_MSI_CUSTOM_ACTION     0x7014u
#define TAG_LOOKUP                0x7017u
#define TAG_CONTEXT               0x7018u
#define TAG_CONTEXT_REF           0x7019u
#define TAG_REINSTALL_UPGRADE     0x7027u
#define TAG_BLOCK_UPGRADE         0x7029u
#define TAG_MSI_WILDCARD_PACKAGE  0x7061u
#define TAG_STRINGTABLE           0x7801u
#define TAG_INDEXES               0x7802u
#define TAG_INDEX                 0x7803u

#define TAG_NAME                  0x6001u
#define TAG_DLLFILE               0x600Au
#define TAG_MSI_TRANSFORM_FILE    0x601Fu

#define TAG_SIZE                  0x4001u
#define TAG_CHECKSUM              0x4003u
#define TAG_SHIM_TAGID            0x4004u
#define TAG_INDEX_FLAGS           0x4016u
#define TAG_MSI_TRANSFORM_TAGID   0x401Bu
#define TAG_OS_PLATFORM           0x4023u
#define TAG_CONTEXT_TAGID         0x4030u

#define TAG_INDEX_TAG             0x3802u
#define TAG_INDEX_KEY             0x3803u

#define TAG_STRINGTABLE_ITEM      0x8801u
#define TAG_FILE_BITS             0x9003u
#define TAG_EXE_ID                0x9004u
#define TAG_MSI_PACKAGE_ID        0x9006u
#define TAG_DATABASE_ID           0x9007u
#define TAG_INDEX_BITS            0x9801u

#define HID_DOS_PATHS             0x00000001u
#define SDB_DATABASE_MAIN_SHIM    0x80030000u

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

static ULONGLONG ascii_str_key(const char *s) {
    BYTE key[8];
    memset(key, 0, sizeof(key));
    for (size_t i = 0; i < 8 && s[i] != '\0'; ++i) {
        BYTE c = (BYTE)s[i];
        if (c >= 'a' && c <= 'z') c = (BYTE)(c - 'a' + 'A');
        key[i] = c;
    }
    ULONGLONG v = 0;
    memcpy(&v, key, 8);
    return v;
}

static DWORD calc_sdb_checksum(const BYTE *buf, size_t len) {
    DWORD sum = 0;
    for (size_t i = 0; i + 4 <= len; i += 4) {
        DWORD w = 0;
        memcpy(&w, buf + i, 4);
        sum += w;
        sum = (sum >> 1) | (sum << 31);
    }
    return sum;
}

static BOOL write_all(LPCWSTR path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static BOOL read_all(LPCWSTR path, BYTE *out, DWORD cap, DWORD *got_out) {
    HANDLE h = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD got = 0;
    BOOL ok = ReadFile(h, out, cap, &got, NULL);
    CloseHandle(h);
    if (ok && got_out) *got_out = got;
    return ok;
}

static size_t build_sdb_fixture(
    BYTE *out,
    size_t cap,
    const GUID *db_guid,
    const GUID *ctx_guid,
    const GUID *lookup_guid,
    const GUID *msi_pkg_guid,
    const GUID *msi_exe_guid,
    const GUID *wc_exe_guid,
    const BYTE *xform_data,
    size_t xform_len,
    DWORD exe_size,
    DWORD exe_csum,
    BOOL include_wildcard
) {
    BYTE st_mem[2048];
    Writer st = {st_mem, 0, sizeof(st_mem)};
    DWORD s_db      = add_st(&st, L"Sdb52GuestDB");
    DWORD s_layer   = add_st(&st, L"WIN8RTM");
    DWORD s_lpref   = add_st(&st, L"!#WIN8RTM");
    DWORD s_shim    = add_st(&st, L"GoodShim");
    DWORD s_dll     = add_st(&st, L"AcGenral.dll");
    DWORD s_bshim   = add_st(&st, L"BadShim");
    DWORD s_bdll    = add_st(&st, L"UntrustedCustom.dll");
    DWORD s_ctx     = add_st(&st, L"CtxOne");
    DWORD s_lookup  = add_st(&st, L"LookupEntry");
    DWORD s_exe     = add_st(&st, L"guest52.exe");
    DWORD s_xform   = add_st(&st, L"GuestMst");
    DWORD s_mfile   = add_st(&st, L"guest52.mst");

    BYTE sh1_mem[64], sh2_mem[64], ctx_mem[64], xf_mem[64], fl_mem[128], lib_mem[512];
    Writer sh1 = {sh1_mem, 0, sizeof(sh1_mem)};
    w_dw(&sh1, TAG_NAME, s_shim);
    w_dw(&sh1, TAG_DLLFILE, s_dll);

    Writer sh2 = {sh2_mem, 0, sizeof(sh2_mem)};
    w_dw(&sh2, TAG_NAME, s_bshim);
    w_dw(&sh2, TAG_DLLFILE, s_bdll);

    Writer ctx = {ctx_mem, 0, sizeof(ctx_mem)};
    w_dw(&ctx, TAG_NAME, s_ctx);
    w_bin(&ctx, TAG_EXE_ID, ctx_guid, 16);

    Writer xf = {xf_mem, 0, sizeof(xf_mem)};
    w_dw(&xf, TAG_NAME, s_xform);
    w_dw(&xf, TAG_MSI_TRANSFORM_FILE, s_mfile);

    Writer fl = {fl_mem, 0, sizeof(fl_mem)};
    w_dw(&fl, TAG_NAME, s_mfile);
    w_bin(&fl, TAG_FILE_BITS, xform_data, xform_len);

    Writer lib = {lib_mem, 0, sizeof(lib_mem)};
    DWORD rel_sh1 = w_list(&lib, TAG_SHIM, sh1.buf, sh1.len);
    DWORD rel_sh2 = w_list(&lib, TAG_SHIM, sh2.buf, sh2.len);
    DWORD rel_ctx = w_list(&lib, TAG_CONTEXT, ctx.buf, ctx.len);
    DWORD rel_xf  = w_list(&lib, TAG_MSI_TRANSFORM, xf.buf, xf.len);
    (void)w_list(&lib, TAG_FILE, fl.buf, fl.len);

    BYTE db_mem[2048];
    Writer db = {db_mem, 0, sizeof(db_mem)};
    w_dw(&db, TAG_NAME, s_db);
    w_bin(&db, TAG_DATABASE_ID, db_guid, 16);

    DWORD lib_base = 12u + 6u + (DWORD)db.len + 6u;
    DWORD ti_sh1 = lib_base + rel_sh1;
    DWORD ti_sh2 = lib_base + rel_sh2;
    DWORD ti_ctx = lib_base + rel_ctx;
    DWORD ti_xf  = lib_base + rel_xf;

    (void)w_list(&db, TAG_LIBRARY, lib.buf, lib.len);

    BYTE sr1_mem[32], sr2_mem[32], cr_mem[32], lay_mem[256];
    Writer sr1 = {sr1_mem, 0, sizeof(sr1_mem)};
    w_dw(&sr1, TAG_NAME, s_shim);
    w_dw(&sr1, TAG_SHIM_TAGID, ti_sh1);

    Writer sr2 = {sr2_mem, 0, sizeof(sr2_mem)};
    w_dw(&sr2, TAG_NAME, s_bshim);
    w_dw(&sr2, TAG_SHIM_TAGID, ti_sh2);

    Writer cr = {cr_mem, 0, sizeof(cr_mem)};
    w_dw(&cr, TAG_NAME, s_ctx);
    w_dw(&cr, TAG_CONTEXT_TAGID, ti_ctx);

    Writer lay = {lay_mem, 0, sizeof(lay_mem)};
    w_dw(&lay, TAG_NAME, s_layer);
    (void)w_list(&lay, TAG_SHIM_REF, sr1.buf, sr1.len);
    (void)w_list(&lay, TAG_SHIM_REF, sr2.buf, sr2.len);
    (void)w_list(&lay, TAG_CONTEXT_REF, cr.buf, cr.len);
    (void)w_list(&db, TAG_LAYER, lay.buf, lay.len);

    BYTE lr_mem[32], exe_mem[256];
    Writer lr = {lr_mem, 0, sizeof(lr_mem)};
    w_dw(&lr, TAG_NAME, s_lpref);

    Writer exe = {exe_mem, 0, sizeof(exe_mem)};
    w_dw(&exe, TAG_NAME, s_exe);
    w_dw(&exe, TAG_SIZE, exe_size);
    w_dw(&exe, TAG_CHECKSUM, exe_csum);
    w_dw(&exe, TAG_OS_PLATFORM, 0x04u); /* AMD64 */
    (void)w_list(&exe, TAG_BLOCK_UPGRADE, NULL, 0);
    (void)w_list(&exe, TAG_REINSTALL_UPGRADE, NULL, 0);
    (void)w_list(&exe, TAG_LAYER, lr.buf, lr.len);
    DWORD rel_exe = w_list(&db, TAG_EXE, exe.buf, exe.len);
    DWORD ti_exe = 12u + 6u + rel_exe;

    BYTE lkp_mem[64];
    Writer lkp = {lkp_mem, 0, sizeof(lkp_mem)};
    w_dw(&lkp, TAG_NAME, s_lookup);
    w_bin(&lkp, TAG_EXE_ID, lookup_guid, 16);
    DWORD rel_lkp = w_list(&db, TAG_LOOKUP, lkp.buf, lkp.len);
    DWORD ti_lkp = 12u + 6u + rel_lkp;

    if (include_wildcard) {
        BYTE wc_mem[64];
        Writer wc = {wc_mem, 0, sizeof(wc_mem)};
        w_bin(&wc, TAG_EXE_ID, wc_exe_guid, 16);
        (void)w_list(&wc, TAG_MSI_CUSTOM_ACTION, NULL, 0);
        (void)w_list(&db, TAG_MSI_WILDCARD_PACKAGE, wc.buf, wc.len);
    }

    BYTE xfr_mem[32], msi_mem[128];
    Writer xfr = {xfr_mem, 0, sizeof(xfr_mem)};
    w_dw(&xfr, TAG_NAME, s_xform);
    w_dw(&xfr, TAG_MSI_TRANSFORM_TAGID, ti_xf);

    Writer msi = {msi_mem, 0, sizeof(msi_mem)};
    w_bin(&msi, TAG_MSI_PACKAGE_ID, msi_pkg_guid, 16);
    w_bin(&msi, TAG_EXE_ID, msi_exe_guid, 16);
    (void)w_list(&msi, TAG_APPHELP, NULL, 0);
    (void)w_list(&msi, TAG_MSI_TRANSFORM_REF, xfr.buf, xfr.len);
    DWORD rel_msi = w_list(&db, TAG_MSI_PACKAGE, msi.buf, msi.len);
    DWORD ti_msi = 12u + 6u + rel_msi;

    BYTE idxs_mem[512];
    Writer idxs = {idxs_mem, 0, sizeof(idxs_mem)};
    struct { WORD t; WORD k; ULONGLONG key; DWORD tid; } specs[3] = {
        { TAG_MSI_PACKAGE, TAG_MSI_PACKAGE_ID, guid_xor_key(msi_pkg_guid), ti_msi },
        { TAG_LOOKUP,      TAG_NAME,           ascii_str_key("LookupEntry"), ti_lkp },
        { TAG_EXE,         TAG_NAME,           ascii_str_key("guest52.exe"), ti_exe },
    };
    for (int i = 0; i < 3; ++i) {
        BYTE ie_mem[64], bits[12];
        Writer ie = {ie_mem, 0, sizeof(ie_mem)};
        w_wd(&ie, TAG_INDEX_TAG, specs[i].t);
        w_wd(&ie, TAG_INDEX_KEY, specs[i].k);
        w_dw(&ie, TAG_INDEX_FLAGS, 0);
        memcpy(bits, &specs[i].key, 8);
        memcpy(bits + 8, &specs[i].tid, 4);
        w_bin(&ie, TAG_INDEX_BITS, bits, 12);
        (void)w_list(&idxs, TAG_INDEX, ie.buf, ie.len);
    }

    Writer sdb = {out, 0, cap};
    w_u32(&sdb, 2u);
    w_u32(&sdb, 1u);
    w_bytes(&sdb, "sdbf", 4);
    (void)w_list(&sdb, TAG_DATABASE, db.buf, db.len);
    (void)w_list(&sdb, TAG_INDEXES, idxs.buf, idxs.len);
    (void)w_list(&sdb, TAG_STRINGTABLE, st.buf, st.len);
    return sdb.len;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE app = LoadLibraryA("apphelp.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(k32 != NULL && app != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(app) && is_port_builtin(adv));

    GET(app, SdbInitDatabaseExFn, SdbInitDatabaseEx);
    GET(app, SdbSetImageTypeFn, SdbSetImageType);
    GET(app, SdbOpenLocalDatabaseFn, SdbOpenLocalDatabase);
    GET(app, SdbCloseLocalDatabaseFn, SdbCloseLocalDatabase);
    GET(app, SdbGetLocalPDBFn, SdbGetLocalPDB);
    GET(app, SdbResolveDatabaseFn, SdbResolveDatabase);
    GET(app, SdbOpenDbFromGuidFn, SdbOpenDbFromGuid);
    GET(app, SdbGetNthUserSdbFn, SdbGetNthUserSdb);
    GET(app, SdbAddLayerTagRefToQueryFn, SdbAddLayerTagRefToQuery);
    GET(app, SdbGetNamedLayerFn, SdbGetNamedLayer);
    GET(app, SdbBuildCompatEnvVariablesFn, SdbBuildCompatEnvVariables);
    GET(app, SdbGetDllPathFn, SdbGetDllPath);
    GET(app, SdbQueryBlockUpgradeFn, SdbQueryBlockUpgrade);
    GET(app, SdbQueryReinstallUpgradeFn, SdbQueryReinstallUpgrade);
    GET(app, SdbQueryContextFn, SdbQueryContext);
    GET(app, SdbQueryNameFn, SdbQueryName);
    GET(app, SdbGetDatabaseMatchFn, SdbGetDatabaseMatch);
    GET(app, SdbFindFirstMsiPackageFn, SdbFindFirstMsiPackage);
    GET(app, SdbFindFirstMsiPackage_StrFn, SdbFindFirstMsiPackage_Str);
    GET(app, SdbFindNextMsiPackageFn, SdbFindNextMsiPackage);
    GET(app, SdbGetMsiPackageInformationFn, SdbGetMsiPackageInformation);
    GET(app, SdbEnumMsiTransformsFn, SdbEnumMsiTransforms);
    GET(app, SdbReadMsiTransformInfoFn, SdbReadMsiTransformInfo);
    GET(app, SdbCreateMsiTransformFileFn, SdbCreateMsiTransformFile);

    GET(app, SdbReleaseDatabaseFn, SdbReleaseDatabase);
    GET(app, SdbGetDatabaseIDFn, SdbGetDatabaseID);
    GET(app, SdbFindFirstTagRefFn, SdbFindFirstTagRef);
    GET(app, SdbFindNextTagRefFn, SdbFindNextTagRef);
    GET(app, SdbIsTagrefFromMainDBFn, SdbIsTagrefFromMainDB);
    GET(app, SdbIsTagrefFromLocalDBFn, SdbIsTagrefFromLocalDB);
    GET(app, SdbRegisterDatabaseFn, SdbRegisterDatabase);
    GET(app, SdbUnregisterDatabaseFn, SdbUnregisterDatabase);

    GET(adv, RegCreateKeyExWFn, RegCreateKeyExW);
    GET(adv, RegOpenKeyExWFn, RegOpenKeyExW);
    GET(adv, RegSetValueExWFn, RegSetValueExW);
    GET(adv, RegDeleteValueWFn, RegDeleteValueW);
    GET(adv, RegDeleteKeyWFn, RegDeleteKeyW);
    GET(adv, RegCloseKeyFn, RegCloseKey);

    /* Other Sdb exports resolve independently of database initialization. */
    const char *withheld[] = {
        "SdbDumpSearchPathPartCaches",
        "SdbFreeFileInfo",
        "SdbGetFileInfo",
        "SdbGetShowDebugInfoOption",
        "SdbGetShowDebugInfoOptionValue",
        "SdbShowApphelpDialog",
        "SdbShowApphelpFromQuery",
        "SdbApphelpNotify",
        "SdbOpenApphelpInformation",
    };
    for (size_t i = 0; i < sizeof(withheld) / sizeof(withheld[0]); ++i) {
        FARPROC fp = GetProcAddress(app, withheld[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pSdbInitDatabaseEx);
    }

    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 48);

    WCHAR main_sdb[MAX_PATH], local_sdb[MAX_PATH], exe_path[MAX_PATH], mst_path[MAX_PATH];
    CHECK(GetTempFileNameW(temp_dir, L"s5m", 0, main_sdb));
    CHECK(GetTempFileNameW(temp_dir, L"s5l", 0, local_sdb));
    CHECK(GetTempFileNameW(temp_dir, L"s5e", 0, exe_path));
    CHECK(GetTempFileNameW(temp_dir, L"s5t", 0, mst_path));

    /* Use a deterministic basename path for SdbGetDatabaseMatch (guest52.exe). */
    WCHAR named_exe[MAX_PATH];
    wcscpy(named_exe, temp_dir);
    wcscat(named_exe, L"guest52.exe");

    static const BYTE sample_exe[] = "MZ\x90\x00sdb52-guest-sample-payload-for-checksum-check!";
    DWORD sample_len = (DWORD)(sizeof(sample_exe) - 1);
    DWORD sample_csum = calc_sdb_checksum(sample_exe, sample_len);
    CHECK(write_all(named_exe, sample_exe, sample_len));
    CHECK(write_all(exe_path, sample_exe, sample_len));

    static const GUID db_guid      = { 0xa1b2c3d4u, 0x1122u, 0x3344u, { 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc } };
    static const GUID local_guid   = { 0xb2c3d4e5u, 0x2233u, 0x4455u, { 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd } };
    static const GUID ctx_guid     = { 0x10203040u, 0x5060u, 0x7080u, { 0x90, 0xa0, 0xb0, 0xc0, 0xd0, 0xe0, 0xf0, 0x01 } };
    static const GUID lookup_guid  = { 0x20304050u, 0x6070u, 0x8090u, { 0xa0, 0xb0, 0xc0, 0xd0, 0xe0, 0xf0, 0x01, 0x02 } };
    static const GUID msi_pkg_guid = { 0x30405060u, 0x7080u, 0x90a0u, { 0xb0, 0xc0, 0xd0, 0xe0, 0xf0, 0x01, 0x02, 0x03 } };
    static const GUID msi_exe_guid = { 0x40506070u, 0x8090u, 0xa0b0u, { 0xc0, 0xd0, 0xe0, 0xf0, 0x01, 0x02, 0x03, 0x04 } };
    static const GUID wc_exe_guid  = { 0x50607080u, 0x90a0u, 0xb0c0u, { 0xd0, 0xe0, 0xf0, 0x01, 0x02, 0x03, 0x04, 0x05 } };
    static const GUID loc_exe_guid = { 0x60708090u, 0xa0b0u, 0xc0d0u, { 0xe0, 0xf0, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06 } };
    static const GUID std_main     = { 0x11111111u, 0x1111u, 0x1111u, { 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11 } };
    static const GUID wc_fallback  = { 0xffffffffu, 0xffffu, 0xffffu, { 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x70, 0x61 } };
    static const BYTE xform_data[] = "SDB52-MST-BYTES";
    static const BYTE loc_xform[]  = "LOCAL-MST-BYTES";

    BYTE sdb_buf[4096];
    size_t main_len = build_sdb_fixture(
        sdb_buf, sizeof(sdb_buf),
        &db_guid, &ctx_guid, &lookup_guid, &msi_pkg_guid, &msi_exe_guid, &wc_exe_guid,
        xform_data, sizeof(xform_data) - 1, sample_len, sample_csum, TRUE);
    CHECK(write_all(main_sdb, sdb_buf, (DWORD)main_len));

    size_t local_len = build_sdb_fixture(
        sdb_buf, sizeof(sdb_buf),
        &local_guid, &ctx_guid, &lookup_guid, &msi_pkg_guid, &loc_exe_guid, &wc_exe_guid,
        loc_xform, sizeof(loc_xform) - 1, sample_len, sample_csum, FALSE);
    CHECK(write_all(local_sdb, sdb_buf, (DWORD)local_len));

    /* 1. SdbInitDatabaseEx + SdbSetImageType + SdbGetDatabaseMatch */
    HANDLE hsdb = pSdbInitDatabaseEx(HID_DOS_PATHS, main_sdb, IMAGE_FILE_MACHINE_I386);
    CHECK(hsdb != NULL);
    CHECK(pSdbGetDatabaseMatch(hsdb, named_exe, NULL, NULL, 0) == 0);
    pSdbSetImageType(hsdb, IMAGE_FILE_MACHINE_AMD64);
    DWORD tr_exe = pSdbGetDatabaseMatch(hsdb, named_exe, NULL, NULL, 0);
    CHECK(tr_exe != 0 && pSdbIsTagrefFromMainDB(tr_exe) == TRUE);

    /* Match via explicit in-memory view and via open guest HANDLE */
    CHECK(pSdbGetDatabaseMatch(hsdb, L"C:\\Virtual\\guest52.exe", NULL, sample_exe, sample_len) == tr_exe);
    HANDLE hfile = CreateFileW(exe_path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hfile != INVALID_HANDLE_VALUE);
    CHECK(pSdbGetDatabaseMatch(hsdb, L"C:\\Virtual\\guest52.exe", hfile, NULL, 0) == tr_exe);
    CloseHandle(hfile);

    /* 2. SdbOpenLocalDatabase / SdbGetLocalPDB / SdbCloseLocalDatabase */
    CHECK(pSdbGetLocalPDB(hsdb) == NULL);
    CHECK(pSdbCloseLocalDatabase(hsdb) == FALSE);
    CHECK(pSdbOpenLocalDatabase(hsdb, local_sdb) == TRUE);
    HANDLE local_pdb = pSdbGetLocalPDB(hsdb);
    CHECK(local_pdb != NULL);
    GUID got_local_guid;
    memset(&got_local_guid, 0, sizeof(got_local_guid));
    CHECK(pSdbGetDatabaseID(local_pdb, &got_local_guid) == TRUE);
    CHECK(memcmp(&got_local_guid, &local_guid, 16) == 0);
    CHECK(pSdbCloseLocalDatabase(hsdb) == TRUE);
    CHECK(pSdbGetLocalPDB(hsdb) == NULL);
    CHECK(pSdbCloseLocalDatabase(hsdb) == FALSE);

    /* 3. SdbGetNamedLayer + SdbAddLayerTagRefToQuery + SdbBuildCompatEnvVariables */
    DWORD tr_lref = pSdbFindFirstTagRef(hsdb, tr_exe, TAG_LAYER);
    CHECK(tr_lref != 0);
    DWORD tr_layer = pSdbGetNamedLayer(hsdb, tr_lref);
    CHECK(tr_layer != 0);

    BYTE qr_raw[sizeof(SdbQueryResult) + 2];
    memset(qr_raw, 0, sizeof(qr_raw));
    qr_raw[0] = 0xAA;
    qr_raw[sizeof(SdbQueryResult) + 1] = 0xBB;
    SdbQueryResult qr_init;
    memset(&qr_init, 0, sizeof(qr_init));
    qr_init.atrExes[0] = tr_exe;
    qr_init.dwExeCount = 1;
    memcpy(qr_raw + 1, &qr_init, sizeof(qr_init));

    CHECK(pSdbAddLayerTagRefToQuery(hsdb, qr_raw + 1, L"WIN8RTM") == TRUE);
    CHECK(pSdbAddLayerTagRefToQuery(hsdb, qr_raw + 1, L"WIN8RTM") == TRUE);
    SdbQueryResult qr_after;
    memcpy(&qr_after, qr_raw + 1, sizeof(qr_after));
    CHECK(qr_after.dwLayerCount == 1 && qr_after.atrLayers[0] == tr_layer);
    CHECK((qr_after.dwFlags & 0x81u) == 0x81u);

    DWORD shim_cnt = 0;
    DWORD need_cch = pSdbBuildCompatEnvVariables(hsdb, qr_raw + 1, 2u, 0, NULL, 0, &shim_cnt);
    CHECK(shim_cnt == 2u && need_cch == 26u); /* "__COMPAT_LAYER=!#WIN8RTM\0\0" */
    WCHAR env_buf[48];
    memset(env_buf, 0xCC, sizeof(env_buf));
    DWORD got_cch = pSdbBuildCompatEnvVariables(hsdb, qr_raw + 1, 2u, 0, env_buf, 48u, &shim_cnt);
    CHECK(got_cch == 25u && shim_cnt == 2u);
    CHECK(wcscmp(env_buf, L"__COMPAT_LAYER=!#WIN8RTM") == 0);
    CHECK(env_buf[24] == 0 && env_buf[25] == 0);

    /* 4. SdbGetDllPath */
    DWORD tr_sr1 = pSdbFindFirstTagRef(hsdb, tr_layer, TAG_SHIM_REF);
    DWORD tr_sr2 = pSdbFindNextTagRef(hsdb, tr_layer, tr_sr1);
    CHECK(tr_sr1 != 0 && tr_sr2 != 0);
    WCHAR dll_buf[64];
    CHECK(pSdbGetDllPath(hsdb, tr_sr1, dll_buf, 64u) == TRUE);
    CHECK(wcscmp(dll_buf, L"AcGenral.dll") == 0);
    CHECK(pSdbGetDllPath(hsdb, tr_sr2, dll_buf, 64u) == FALSE);

    /* 5. SdbQueryBlockUpgrade, SdbQueryReinstallUpgrade, SdbQueryContext */
    BOOL blk = FALSE, reinst = FALSE;
    CHECK(pSdbQueryBlockUpgrade(hsdb, qr_raw + 1, &blk) == TRUE && blk == TRUE);
    CHECK(pSdbQueryReinstallUpgrade(hsdb, qr_raw + 1, &reinst) == TRUE && reinst == TRUE);

    DWORD ctx_cnt = 0;
    CHECK(pSdbQueryContext(hsdb, qr_raw + 1, TAG_EXE_ID, NULL, &ctx_cnt) == TRUE && ctx_cnt == 1u);
    BYTE ctx_raw[sizeof(GUID) + 2];
    memset(ctx_raw, 0x55, sizeof(ctx_raw));
    CHECK(pSdbQueryContext(hsdb, qr_raw + 1, TAG_EXE_ID, (GUID *)(void *)(ctx_raw + 1), &ctx_cnt) == TRUE);
    CHECK(ctx_cnt == 1u && memcmp(ctx_raw + 1, &ctx_guid, 16) == 0);
    CHECK(ctx_raw[0] == 0x55 && ctx_raw[sizeof(GUID) + 1] == 0x55);
    CHECK(qr_raw[0] == 0xAA && qr_raw[sizeof(SdbQueryResult) + 1] == 0xBB);

    /* 6. SdbQueryName */
    BYTE qn_raw[sizeof(SdbQueryResult) + 2];
    memset(qn_raw, 0x77, sizeof(qn_raw));
    CHECK(pSdbQueryName(hsdb, L"lookupentry", qn_raw + 1) == TRUE);
    SdbQueryResult qn;
    memcpy(&qn, qn_raw + 1, sizeof(qn));
    CHECK(qn.dwExeCount == 1u && qn.atrExes[0] != 0);
    CHECK(memcmp(&qn.guidID, &lookup_guid, 16) == 0);
    CHECK(memcmp(&qn.rgGuidDB[0], &db_guid, 16) == 0);
    CHECK(qn_raw[0] == 0x77 && qn_raw[sizeof(SdbQueryResult) + 1] == 0x77);

    /* 7. MSI index lookup + local-to-main chaining + metadata + transforms + file extract */
    {
        BYTE fi_raw[74];
        memset(fi_raw, 0xEE, sizeof(fi_raw));
        /* Local DB + Main DB chaining via SdbFindFirstMsiPackage */
        DWORD tr_loc_msi = pSdbFindFirstMsiPackage(hsdb, &msi_pkg_guid, local_sdb, fi_raw + 1);
        CHECK(tr_loc_msi != 0 && pSdbIsTagrefFromLocalDB(tr_loc_msi) == TRUE);

        MsiPackageInfo pinfo;
        CHECK(pSdbGetMsiPackageInformation(hsdb, tr_loc_msi, &pinfo) == TRUE);
        CHECK(memcmp(&pinfo.guidID, &loc_exe_guid, 16) == 0);
        CHECK(memcmp(&pinfo.guidPackageID, &msi_pkg_guid, 16) == 0);
        CHECK(memcmp(&pinfo.guidDB, &local_guid, 16) == 0);
        CHECK(pinfo.dwFlags == 0x1u);

        /* Advance into main DB: first wildcard package, then indexed MSI package, then end */
        DWORD tr_wc = pSdbFindNextMsiPackage(hsdb, fi_raw + 1);
        CHECK(tr_wc != 0 && pSdbIsTagrefFromMainDB(tr_wc) == TRUE);
        CHECK(pSdbGetMsiPackageInformation(hsdb, tr_wc, &pinfo) == TRUE);
        CHECK(memcmp(&pinfo.guidID, &wc_exe_guid, 16) == 0);
        CHECK(memcmp(&pinfo.guidPackageID, &wc_fallback, 16) == 0);
        CHECK(pinfo.dwFlags == 0x2u);

        DWORD tr_main_msi = pSdbFindNextMsiPackage(hsdb, fi_raw + 1);
        CHECK(tr_main_msi != 0 && pSdbIsTagrefFromMainDB(tr_main_msi) == TRUE);
        CHECK(pSdbFindNextMsiPackage(hsdb, fi_raw + 1) == 0);
        CHECK(fi_raw[0] == 0xEE && fi_raw[73] == 0xEE);

        /* SdbFindFirstMsiPackage_Str directly against main DB */
        DWORD tr_str = pSdbFindFirstMsiPackage_Str(
            hsdb, L"{30405060-7080-90a0-b0c0-d0e0f0010203}", NULL, fi_raw + 1);
        CHECK(tr_str == tr_wc);
        CHECK(pSdbFindNextMsiPackage(hsdb, fi_raw + 1) == tr_main_msi);

        /* SdbEnumMsiTransforms + SdbReadMsiTransformInfo + SdbCreateMsiTransformFile */
        DWORD xsz = 0;
        CHECK(pSdbEnumMsiTransforms(hsdb, tr_main_msi, NULL, &xsz) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(xsz == 4u);
        DWORD xrefs[2] = { 0, 0 };
        xsz = sizeof(xrefs);
        CHECK(pSdbEnumMsiTransforms(hsdb, tr_main_msi, xrefs, &xsz) == ERROR_SUCCESS);
        CHECK(xsz == 4u && xrefs[0] != 0);

        BYTE ti_raw[sizeof(MsiTransformInfo) + 2];
        memset(ti_raw, 0x99, sizeof(ti_raw));
        CHECK(pSdbReadMsiTransformInfo(hsdb, xrefs[0], ti_raw + 1) == TRUE);
        MsiTransformInfo tinfo;
        memcpy(&tinfo, ti_raw + 1, sizeof(tinfo));
        CHECK(tinfo.lpszTransformName != NULL && wcscmp(tinfo.lpszTransformName, L"GuestMst") == 0);
        CHECK(tinfo.trTransform != 0 && tinfo.trFile != 0);
        CHECK(ti_raw[0] == 0x99 && ti_raw[sizeof(MsiTransformInfo) + 1] == 0x99);

        // GetTempFileNameW created an empty file. Extraction must not replace it.
        CHECK(!pSdbCreateMsiTransformFile(hsdb, mst_path, ti_raw + 1));
        CHECK(GetLastError() == ERROR_FILE_EXISTS);
        CHECK(DeleteFileW(mst_path));
        CHECK(pSdbCreateMsiTransformFile(hsdb, mst_path, ti_raw + 1) == TRUE);
        BYTE read_back[64];
        DWORD read_got = 0;
        CHECK(read_all(mst_path, read_back, sizeof(read_back), &read_got) == TRUE);
        CHECK(read_got == sizeof(xform_data) - 1);
        CHECK(memcmp(read_back, xform_data, read_got) == 0);
    }

    /* 8. SdbResolveDatabase + SdbOpenDbFromGuid */
    {
        WCHAR resolved[MAX_PATH];
        DWORD db_ty = 0;
        DWORD cch = pSdbResolveDatabase(hsdb, &std_main, &db_ty, resolved, MAX_PATH);
        CHECK(cch > 0 && db_ty == SDB_DATABASE_MAIN_SHIM);
        CHECK(wcscmp(resolved, L"C:\\Windows\\AppPatch\\sysmain.sdb") == 0);

        CHECK(pSdbRegisterDatabase(main_sdb, 0x80010004u) == TRUE);
        cch = pSdbResolveDatabase(hsdb, &db_guid, &db_ty, resolved, MAX_PATH);
        CHECK(cch > 0 && db_ty == 0x00010004u);
        CHECK(wcscmp(resolved, main_sdb) == 0);

        HANDLE o_hsdb = NULL, o_pdb = NULL;
        CHECK(pSdbOpenDbFromGuid(&db_guid, IMAGE_FILE_MACHINE_AMD64, &o_hsdb, &o_pdb) == TRUE);
        CHECK(o_hsdb != NULL && o_pdb != NULL);
        GUID opened_id;
        memset(&opened_id, 0, sizeof(opened_id));
        CHECK(pSdbGetDatabaseID(o_pdb, &opened_id) == TRUE);
        CHECK(memcmp(&opened_id, &db_guid, 16) == 0);
        pSdbReleaseDatabase(o_hsdb);
        CHECK(pSdbUnregisterDatabase(&db_guid) == TRUE);
    }

    /* 9. SdbGetNthUserSdb (descending timestamp order) */
    {
        const WCHAR *custom_sub = L"Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Custom\\zero_sdb52_app.exe";
        HKEY hkey = NULL;
        CHECK(pRegCreateKeyExW(
            HKEY_LOCAL_MACHINE, custom_sub, 0, NULL, 0,
            KEY_SET_VALUE | KEY_QUERY_VALUE | DELETE, NULL, &hkey, NULL) == ERROR_SUCCESS);

        static const GUID g_old = { 0x00000011u, 0x2222u, 0x3333u, { 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb } };
        static const GUID g_new = { 0x00000022u, 0x2222u, 0x3333u, { 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb } };
        const WCHAR *v_old = L"{00000011-2222-3333-4455-66778899aabb}.sdb";
        const WCHAR *v_new = L"{00000022-2222-3333-4455-66778899aabb}.sdb";
        ULONGLONG ts_old = 1000ULL, ts_new = 9000ULL;
        CHECK(pRegSetValueExW(hkey, v_old, 0, REG_QWORD, (const BYTE *)&ts_old, 8) == ERROR_SUCCESS);
        CHECK(pRegSetValueExW(hkey, v_new, 0, REG_QWORD, (const BYTE *)&ts_new, 8) == ERROR_SUCCESS);

        DWORD u_idx = 0;
        GUID u_out;
        CHECK(pSdbGetNthUserSdb(hsdb, L"zero_sdb52_app.exe", FALSE, &u_idx, &u_out) == TRUE);
        CHECK(u_idx == 1u && memcmp(&u_out, &g_new, 16) == 0);
        CHECK(pSdbGetNthUserSdb(hsdb, L"zero_sdb52_app.exe", FALSE, &u_idx, &u_out) == TRUE);
        CHECK(u_idx == 2u && memcmp(&u_out, &g_old, 16) == 0);
        CHECK(pSdbGetNthUserSdb(hsdb, L"zero_sdb52_app.exe", FALSE, &u_idx, &u_out) == FALSE);

        pRegDeleteValueW(hkey, v_old);
        pRegDeleteValueW(hkey, v_new);
        pRegCloseKey(hkey);
        HKEY parent = NULL;
        if (pRegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                L"Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Custom",
                0, DELETE, &parent) == ERROR_SUCCESS) {
            pRegDeleteKeyW(parent, L"zero_sdb52_app.exe");
            pRegCloseKey(parent);
        }
    }

    pSdbReleaseDatabase(hsdb);

    DeleteFileW(main_sdb);
    DeleteFileW(local_sdb);
    DeleteFileW(exe_path);
    DeleteFileW(named_exe);
    DeleteFileW(mst_path);
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(app));

    puts("PASS zero_sdb52");
    return 0;
}
