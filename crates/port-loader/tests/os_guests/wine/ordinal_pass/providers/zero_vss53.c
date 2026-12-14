// Dynamic Win64 guest test for verified guest-local vssapi.dll exports:
//   - 18 CVssJetWriter::On* virtual hooks (db/wine12_exports.tsv)
//   - ?CreateVssSnapshotSetDescription@@YAJU_GUID@@JPEAPEAVIVssSnapshotSetDescription@@@Z
//   - ?LoadVssSnapshotSetDescription@@YAJPEBGPEAPEAVIVssSnapshotSetDescription@@U_GUID@@@Z
//   - CreateVssExamineWriterMetadataInternal & ?CreateVssExamineWriterMetadata@@YAJ...
//   - CreateVssExpressWriterInternal
// Exercises positive round-trips, negative/error paths, unaligned (+1 byte)
// output pointers and 1-byte bool guards, exact 72-byte VSS_COMPONENTINFO ABI,
// and confirms no fake backups or host express-writer registration mutations.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define GET_RAW(lib, type, sym) ((type)(void *)GetProcAddress((lib), (sym)))

/* Verified VSS HRESULTs */
#define LOCAL_E_ACCESSDENIED             ((HRESULT)0x80070005L)
#define LOCAL_VSS_E_OBJECT_NOT_FOUND     ((HRESULT)0x80042308L)
#define LOCAL_VSS_E_OBJECT_ALREADY_EXIST ((HRESULT)0x8004230DL)
#define LOCAL_VSS_E_INVALID_XML_DOCUMENT ((HRESULT)0x80042311L)
#define LOCAL_VSS_E_NOT_SUPPORTED        ((HRESULT)0x8004232FL)

/* Verified Win64 VSS_COMPONENTINFO (0x48 = 72 bytes) */
typedef struct _LOCAL_VSS_COMPONENTINFO {
    UINT   type;
    UINT   _pad0;
    WCHAR *bstrLogicalPath;
    WCHAR *bstrComponentName;
    WCHAR *bstrCaption;
    BYTE  *pbIcon;
    UINT   cbIcon;
    BYTE   bRestoreMetadata;
    BYTE   bNotifyOnBackupComplete;
    BYTE   bSelectable;
    BYTE   bSelectableForRestore;
    DWORD  dwComponentFlags;
    UINT   cFileCount;
    UINT   cDatabases;
    UINT   cLogFiles;
    UINT   cDependencies;
    UINT   _pad1;
} LOCAL_VSS_COMPONENTINFO;

_Static_assert(sizeof(LOCAL_VSS_COMPONENTINFO) == 0x48, "VSS_COMPONENTINFO size");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, bstrLogicalPath) == 0x08, "bstrLogicalPath");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, bstrComponentName) == 0x10, "bstrComponentName");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, bstrCaption) == 0x18, "bstrCaption");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, pbIcon) == 0x20, "pbIcon");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, cbIcon) == 0x28, "cbIcon");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, bRestoreMetadata) == 0x2c, "bRestoreMetadata");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, bNotifyOnBackupComplete) == 0x2d, "bNotify");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, bSelectable) == 0x2e, "bSelectable");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, bSelectableForRestore) == 0x2f, "bSelRestore");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, dwComponentFlags) == 0x30, "dwComponentFlags");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, cFileCount) == 0x34, "cFileCount");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, cDatabases) == 0x38, "cDatabases");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, cLogFiles) == 0x3c, "cLogFiles");
_Static_assert(offsetof(LOCAL_VSS_COMPONENTINFO, cDependencies) == 0x40, "cDependencies");

/* COM vtable call helpers */
typedef HRESULT (WINAPI *fn_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *fn_ref)(void *);

static void *vt_slot(void *obj, size_t slot) {
    void **vtbl = *(void ***)obj;
    return vtbl[slot];
}

static HRESULT com_qi(void *obj, const GUID *iid, void **ppv) {
    return ((fn_qi)vt_slot(obj, 0))(obj, iid, ppv);
}

static ULONG com_release(void *obj) {
    return ((fn_ref)vt_slot(obj, 2))(obj);
}

/* Verified IIDs from retail vssapi.dll */
static const GUID LOCAL_IID_IUnknown =
    {0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID LOCAL_IID_IVssExamineWriterMetadata =
    {0x902fcf7f, 0xb7fd, 0x42f8, {0x81, 0xf1, 0xb2, 0xe4, 0x00, 0xb1, 0xe5, 0xbd}};
static const GUID LOCAL_IID_IVssExamineWriterMetadataEx =
    {0x0c0e5ec0, 0xca44, 0x472b, {0xb7, 0x02, 0xe6, 0x52, 0xdb, 0x1c, 0x04, 0x51}};
static const GUID LOCAL_IID_IVssExamineWriterMetadataEx2 =
    {0xce115780, 0xa611, 0x431b, {0xb5, 0x7f, 0xc3, 0x83, 0x03, 0xab, 0x6a, 0xee}};
static const GUID LOCAL_IID_IVssExpressWriter =
    {0xe33affdc, 0x59c7, 0x47b1, {0x97, 0xd5, 0x42, 0x66, 0x59, 0x8f, 0x62, 0x35}};
static const GUID LOCAL_IID_IVssCreateExpressWriterMetadata =
    {0x9c772e77, 0xb26e, 0x427f, {0x92, 0xdd, 0xc9, 0x96, 0xf4, 0x1e, 0xa5, 0xe3}};

/* Export typedefs */
typedef void    (WINAPI *fn_jet_void)(void *);
typedef BYTE    (WINAPI *fn_jet_b0)(void *);
typedef BYTE    (WINAPI *fn_jet_b1)(void *, void *);
typedef BYTE    (WINAPI *fn_jet_b1_flag)(void *, BYTE);
typedef BYTE    (WINAPI *fn_jet_b2_flag)(void *, void *, BYTE);
typedef HRESULT (WINAPI *fn_create_sset)(GUID, LONG, void **);
typedef HRESULT (WINAPI *fn_load_sset)(LPCWSTR, void **, GUID);
typedef HRESULT (WINAPI *fn_create_ewm)(LPCWSTR, void **);
typedef HRESULT (WINAPI *fn_create_ew)(void **);
typedef HRESULT (WINAPI *fn_create_bc)(void **);
typedef void    (WINAPI *fn_sys_free)(WCHAR *);
typedef void    (WINAPI *fn_cotask_free)(void *);

/* IVssSnapshotSetDescription method typedefs */
typedef HRESULT (WINAPI *fn_out_bstr)(void *, WCHAR **);
typedef HRESULT (WINAPI *fn_in_wstr)(void *, LPCWSTR);
typedef HRESULT (WINAPI *fn_out_guid)(void *, GUID *);
typedef HRESULT (WINAPI *fn_in_guid)(void *, GUID);
typedef HRESULT (WINAPI *fn_out_long)(void *, LONG *);
typedef HRESULT (WINAPI *fn_in_long)(void *, LONG);
typedef HRESULT (WINAPI *fn_out_uint)(void *, UINT *);
typedef HRESULT (WINAPI *fn_out_i64)(void *, LONGLONG *);
typedef HRESULT (WINAPI *fn_in_i64)(void *, LONGLONG);
typedef HRESULT (WINAPI *fn_idx_out_obj)(void *, UINT, void **);
typedef HRESULT (WINAPI *fn_guid_out_obj)(void *, GUID, void **);
typedef HRESULT (WINAPI *fn_add_snap)(void *, GUID, GUID);
typedef HRESULT (WINAPI *fn_get_pair_wstr)(void *, WCHAR **, WCHAR **);
typedef HRESULT (WINAPI *fn_set_pair_wstr)(void *, LPCWSTR, LPCWSTR);
typedef HRESULT (WINAPI *fn_out_bool)(void *, BYTE *);
typedef HRESULT (WINAPI *fn_in_bool)(void *, BYTE);
typedef HRESULT (WINAPI *fn_void_hr)(void *);
typedef HRESULT (WINAPI *fn_out_obj)(void *, void **);
typedef HRESULT (WINAPI *fn_add_extent)(void *, ULONGLONG, ULONGLONG);
typedef HRESULT (WINAPI *fn_get_extent)(void *, UINT, ULONGLONG *, ULONGLONG *);
typedef HRESULT (WINAPI *fn_set_lun_basic)(void *, BYTE, BYTE, BOOL, LPCSTR, LPCSTR, LPCSTR, LPCSTR, UINT);
typedef HRESULT (WINAPI *fn_get_lun_basic)(void *, BYTE *, BYTE *, BOOL *, LPSTR *, LPSTR *, LPSTR *, LPSTR *, UINT *);
typedef HRESULT (WINAPI *fn_add_ic)(void *, ULONG, ULONG, const BYTE *, ULONG, const BYTE *);
typedef HRESULT (WINAPI *fn_get_ic)(void *, UINT, ULONG *, ULONG *, BYTE **, ULONG *, BYTE **);
typedef HRESULT (WINAPI *fn_set_sdid)(void *, const BYTE *);
typedef HRESULT (WINAPI *fn_get_sdid)(void *, BYTE **);

/* Writer metadata method typedefs */
typedef HRESULT (WINAPI *fn_ew_create_meta)(void *, GUID, LPCWSTR, UINT, DWORD, DWORD, DWORD, void **);
typedef HRESULT (WINAPI *fn_ew_load_meta)(void *, LPCWSTR, DWORD);
typedef HRESULT (WINAPI *fn_cewm_exclude)(void *, LPCWSTR, LPCWSTR, BYTE);
typedef HRESULT (WINAPI *fn_cewm_add_comp)(void *, UINT, LPCWSTR, LPCWSTR, LPCWSTR, const BYTE *, UINT, BYTE, BYTE, BYTE, BYTE, DWORD);
typedef HRESULT (WINAPI *fn_cewm_add_files)(void *, LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR, BYTE, LPCWSTR, DWORD);
typedef HRESULT (WINAPI *fn_cewm_set_rm)(void *, UINT, LPCWSTR, LPCWSTR, UINT, BYTE);
typedef HRESULT (WINAPI *fn_cewm_add_dep)(void *, LPCWSTR, LPCWSTR, GUID, LPCWSTR, LPCWSTR);
typedef HRESULT (WINAPI *fn_cewm_set_schema)(void *, DWORD);
typedef HRESULT (WINAPI *fn_ewm_get_id)(void *, GUID *, GUID *, WCHAR **, UINT *, UINT *);
typedef HRESULT (WINAPI *fn_ewm_get_id_ex)(void *, GUID *, GUID *, WCHAR **, WCHAR **, UINT *, UINT *);
typedef HRESULT (WINAPI *fn_ewm_counts)(void *, UINT *, UINT *, UINT *);
typedef HRESULT (WINAPI *fn_ewm_get_rm)(void *, UINT *, WCHAR **, WCHAR **, UINT *, BYTE *, UINT *);
typedef HRESULT (WINAPI *fn_ewm_get_ver)(void *, DWORD *, DWORD *);
typedef HRESULT (WINAPI *fn_ewm_get_dword)(void *, DWORD *);
typedef HRESULT (WINAPI *fn_wmc_get_info)(void *, LOCAL_VSS_COMPONENTINFO **);
typedef HRESULT (WINAPI *fn_wmc_free_info)(void *, LOCAL_VSS_COMPONENTINFO *);

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

int main(void) {
    HMODULE vss = LoadLibraryW(L"vssapi.dll");
    HMODULE oleaut = LoadLibraryW(L"oleaut32.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(vss && oleaut && ole32);

    fn_sys_free pSysFreeString = GET_RAW(oleaut, fn_sys_free, "SysFreeString");
    fn_cotask_free pCoTaskMemFree = GET_RAW(ole32, fn_cotask_free, "CoTaskMemFree");
    CHECK(pSysFreeString && pCoTaskMemFree);

    /* --------------------------------------------------------------------- */
    /* 1. All 18 CVssJetWriter::On* virtual hooks                            */
    /* --------------------------------------------------------------------- */
    BYTE writer_buf[34];
    memset(writer_buf, 0x5A, sizeof(writer_buf));
    void *jet = writer_buf + 1; /* intentionally unaligned */
    BYTE writer_before[34];
    memcpy(writer_before, writer_buf, sizeof(writer_buf));

    fn_jet_void on_abort_begin = GET_RAW(vss, fn_jet_void, "?OnAbortBegin@CVssJetWriter@@UEAAXXZ");
    fn_jet_void on_abort_end   = GET_RAW(vss, fn_jet_void, "?OnAbortEnd@CVssJetWriter@@UEAAXXZ");
    CHECK(on_abort_begin && on_abort_end);
    on_abort_begin(jet);
    on_abort_end(jet);
    on_abort_begin(NULL);

    const char *jet_true0[] = {
        "?OnFreezeBegin@CVssJetWriter@@UEAA_NXZ",
        "?OnPrepareSnapshotBegin@CVssJetWriter@@UEAA_NXZ",
        "?OnThawBegin@CVssJetWriter@@UEAA_NXZ"
    };
    for (size_t i = 0; i < sizeof(jet_true0) / sizeof(jet_true0[0]); ++i) {
        fn_jet_b0 fn = GET_RAW(vss, fn_jet_b0, jet_true0[i]);
        CHECK(fn && fn(jet) == 1 && fn(NULL) == 0);
    }

    const char *jet_true1[] = {
        "?OnIdentify@CVssJetWriter@@UEAA_NPEAVIVssCreateWriterMetadata@@@Z",
        "?OnPrepareBackupBegin@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        "?OnPostSnapshot@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        "?OnBackupCompleteBegin@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        "?OnPreRestoreBegin@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        "?OnPostRestoreBegin@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z"
    };
    for (size_t i = 0; i < sizeof(jet_true1) / sizeof(jet_true1[0]); ++i) {
        fn_jet_b1 fn = GET_RAW(vss, fn_jet_b1, jet_true1[i]);
        CHECK(fn && fn(jet, NULL) == 1 && fn(NULL, NULL) == 0);
    }

    const char *jet_true2[] = {
        "?OnBackupCompleteEnd@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@_N@Z",
        "?OnPreRestoreEnd@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@_N@Z",
        "?OnPostRestoreEnd@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@_N@Z"
    };
    for (size_t i = 0; i < sizeof(jet_true2) / sizeof(jet_true2[0]); ++i) {
        fn_jet_b2_flag fn = GET_RAW(vss, fn_jet_b2_flag, jet_true2[i]);
        CHECK(fn && fn(jet, NULL, 0) == 1 && fn(jet, NULL, 1) == 1 && fn(NULL, NULL, 1) == 0);
    }

    const char *jet_prop1[] = {
        "?OnFreezeEnd@CVssJetWriter@@UEAA_N_N@Z",
        "?OnPrepareSnapshotEnd@CVssJetWriter@@UEAA_N_N@Z",
        "?OnThawEnd@CVssJetWriter@@UEAA_N_N@Z"
    };
    for (size_t i = 0; i < sizeof(jet_prop1) / sizeof(jet_prop1[0]); ++i) {
        fn_jet_b1_flag fn = GET_RAW(vss, fn_jet_b1_flag, jet_prop1[i]);
        CHECK(fn && fn(jet, 0) == 0 && fn(jet, 1) == 1 && fn(NULL, 1) == 0);
    }

    fn_jet_b2_flag on_prep_end = GET_RAW(
        vss, fn_jet_b2_flag,
        "?OnPrepareBackupEnd@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@_N@Z");
    CHECK(on_prep_end && on_prep_end(jet, NULL, 0) == 0 && on_prep_end(jet, NULL, 1) == 1 && on_prep_end(NULL, NULL, 1) == 0);
    CHECK(memcmp(writer_before, writer_buf, sizeof(writer_buf)) == 0);

    /* --------------------------------------------------------------------- */
    /* 2. Snapshot Set Description COM constructors & XML round-trip         */
    /* --------------------------------------------------------------------- */
    fn_create_sset pCreateSnapSet = GET_RAW(
        vss, fn_create_sset,
        "?CreateVssSnapshotSetDescription@@YAJU_GUID@@JPEAPEAVIVssSnapshotSetDescription@@@Z");
    fn_load_sset pLoadSnapSet = GET_RAW(
        vss, fn_load_sset,
        "?LoadVssSnapshotSetDescription@@YAJPEBGPEAPEAVIVssSnapshotSetDescription@@U_GUID@@@Z");
    CHECK(pCreateSnapSet && pLoadSnapSet);

    GUID set_id   = {0xa1b2c3d4, 0x1122, 0x3344, {0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc}};
    GUID snap_id  = {0x11111111, 0x2222, 0x3333, {0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55}};
    GUID prov_id  = {0x22222222, 0x3333, 0x4444, {0x55, 0x55, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66}};
    GUID other_id = {0x99999999, 0x9999, 0x9999, {0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99}};
    GUID map_id   = {0x33333333, 0x4444, 0x5555, {0x66, 0x66, 0x77, 0x77, 0x77, 0x77, 0x77, 0x77}};
    GUID lun_id   = {0x44444444, 0x5555, 0x6666, {0x77, 0x77, 0x88, 0x88, 0x88, 0x88, 0x88, 0x88}};
    GUID disk_sig = {0x55555555, 0x6666, 0x7777, {0x88, 0x88, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99}};
    GUID guid_zero;
    memset(&guid_zero, 0, sizeof(guid_zero));

    CHECK(pCreateSnapSet(set_id, 0x10, NULL) == E_INVALIDARG);

    /* Unaligned (+1) out-pointer */
    BYTE unaligned_sset[10];
    memset(unaligned_sset, 0xCC, sizeof(unaligned_sset));
    CHECK(pCreateSnapSet(set_id, 0x10, (void **)(unaligned_sset + 1)) == S_OK);
    CHECK(unaligned_sset[0] == 0xCC && unaligned_sset[9] == 0xCC);
    void *sset = NULL;
    memcpy(&sset, unaligned_sset + 1, sizeof(void *));
    CHECK(sset != NULL);

    /* Retail IVssSnapshotSetDescription::QueryInterface returns E_NOTIMPL */
    void *qi_dummy = (void *)(uintptr_t)0x1234;
    CHECK(com_qi(sset, &LOCAL_IID_IUnknown, &qi_dummy) == E_NOTIMPL && qi_dummy == NULL);

    CHECK(((fn_in_wstr)vt_slot(sset, 7))(sset, L"Guest <Snapshot> & \"Desc\"") == S_OK);
    CHECK(((fn_in_wstr)vt_slot(sset, 9))(sset, L"custom-meta") == S_OK);
    CHECK(((fn_in_long)vt_slot(sset, 13))(sset, 2) == S_OK);
    CHECK(((fn_add_snap)vt_slot(sset, 16))(sset, snap_id, prov_id) == S_OK);
    CHECK(((fn_add_snap)vt_slot(sset, 16))(sset, snap_id, prov_id) == LOCAL_VSS_E_OBJECT_ALREADY_EXIST);

    void *sdesc = NULL;
    CHECK(((fn_guid_out_obj)vt_slot(sset, 15))(sset, snap_id, &sdesc) == S_OK && sdesc != NULL);
    CHECK(((fn_in_i64)vt_slot(sdesc, 7))(sdesc, 133500000000LL) == S_OK);
    CHECK(((fn_in_long)vt_slot(sdesc, 9))(sdesc, 0x00400001) == S_OK);
    CHECK(((fn_set_pair_wstr)vt_slot(sdesc, 11))(sdesc, L"NODE01", L"\\\\?\\Volume{01}\\") == S_OK);
    CHECK(((fn_in_bool)vt_slot(sdesc, 13))(sdesc, 1) == S_OK);
    CHECK(((fn_in_wstr)vt_slot(sdesc, 15))(sdesc, L"SVC01") == S_OK);
    CHECK(((fn_in_wstr)vt_slot(sdesc, 17))(sdesc, L"\\Device\\HarddiskVolumeShadowCopy1") == S_OK);
    CHECK(((fn_set_pair_wstr)vt_slot(sdesc, 19))(sdesc, L"Y:", L"\\share") == S_OK);
    CHECK(((fn_in_guid)vt_slot(sdesc, 24))(sdesc, map_id) == S_OK);
    CHECK(((fn_in_wstr)vt_slot(sdesc, 26))(sdesc, L"C:\\") == S_OK);
    CHECK(((fn_in_wstr)vt_slot(sdesc, 28))(sdesc, L"\\mapped") == S_OK);

    /* LUN mapping + LUN info */
    CHECK(((fn_void_hr)vt_slot(sdesc, 21))(sdesc) == S_OK);
    void *lm = NULL;
    CHECK(((fn_idx_out_obj)vt_slot(sdesc, 22))(sdesc, 0, &lm) == S_OK && lm != NULL);
    CHECK(((fn_add_extent)vt_slot(lm, 3))(lm, 8192ULL, 65536ULL) == S_OK);
    CHECK(((fn_in_wstr)vt_slot(lm, 7))(lm, L"\\\\.\\PhysicalDrive0") == S_OK);
    CHECK(((fn_in_guid)vt_slot(lm, 11))(lm, lun_id) == S_OK);

    void *src_lun = NULL;
    CHECK(((fn_out_obj)vt_slot(lm, 8))(lm, &src_lun) == S_OK && src_lun != NULL);
    CHECK(((fn_set_lun_basic)vt_slot(src_lun, 3))(src_lun, 0, 2, TRUE, "VENDOR", "PROD", "2.1", "SER99", 10) == S_OK);
    CHECK(((fn_in_guid)vt_slot(src_lun, 6))(src_lun, disk_sig) == S_OK);
    const BYTE ic_port[3] = {0x10, 0x20, 0x30};
    const BYTE ic_addr[4] = {0xde, 0xad, 0xbe, 0xef};
    CHECK(((fn_add_ic)vt_slot(src_lun, 7))(src_lun, 2, 3, ic_port, 4, ic_addr) == S_OK);
    BYTE sdid[16] = {1,0,0,0, 16,0,0,0, 1,0,0,0, 0xaa,0xbb,0xcc,0xdd};
    CHECK(((fn_set_sdid)vt_slot(src_lun, 10))(src_lun, sdid) == S_OK);

    WCHAR *snap_xml = NULL;
    CHECK(((fn_out_bstr)vt_slot(sset, 3))(sset, &snap_xml) == S_OK && snap_xml != NULL);

    /* Negative loads: invalid XML and non-matching provider filter */
    void *loaded = (void *)(uintptr_t)0x55;
    CHECK(pLoadSnapSet(L"<BAD/>", &loaded, guid_zero) == LOCAL_VSS_E_INVALID_XML_DOCUMENT && loaded == NULL);
    CHECK(pLoadSnapSet(snap_xml, &loaded, other_id) == LOCAL_VSS_E_OBJECT_NOT_FOUND && loaded == NULL);

    /* Positive load with matching provider filter */
    CHECK(pLoadSnapSet(snap_xml, &loaded, prov_id) == S_OK && loaded != NULL);
    GUID out_set_id;
    LONG out_ctx = 0, out_orig = 0;
    UINT out_cnt = 0;
    WCHAR *out_desc = NULL;
    CHECK(((fn_out_guid)vt_slot(loaded, 5))(loaded, &out_set_id) == S_OK && guid_eq(&out_set_id, &set_id));
    CHECK(((fn_out_long)vt_slot(loaded, 10))(loaded, &out_ctx) == S_OK && out_ctx == 0x10);
    CHECK(((fn_out_uint)vt_slot(loaded, 11))(loaded, &out_cnt) == S_OK && out_cnt == 1);
    CHECK(((fn_out_long)vt_slot(loaded, 12))(loaded, &out_orig) == S_OK && out_orig == 2);
    CHECK(((fn_out_bstr)vt_slot(loaded, 6))(loaded, &out_desc) == S_OK && out_desc && wcscmp(out_desc, L"Guest <Snapshot> & \"Desc\"") == 0);
    pSysFreeString(out_desc);

    void *lsnap = NULL;
    CHECK(((fn_idx_out_obj)vt_slot(loaded, 14))(loaded, 0, &lsnap) == S_OK && lsnap != NULL);
    BYTE dyn_guard[3] = {0x77, 0x00, 0x77};
    CHECK(((fn_out_bool)vt_slot(lsnap, 12))(lsnap, dyn_guard + 1) == S_OK);
    CHECK(dyn_guard[0] == 0x77 && dyn_guard[1] == 1 && dyn_guard[2] == 0x77);
    WCHAR *om = NULL, *ov = NULL;
    CHECK(((fn_get_pair_wstr)vt_slot(lsnap, 10))(lsnap, &om, &ov) == S_OK);
    CHECK(om && ov && wcscmp(om, L"NODE01") == 0 && wcscmp(ov, L"\\\\?\\Volume{01}\\") == 0);
    pSysFreeString(om);
    pSysFreeString(ov);

    void *llm = NULL;
    CHECK(((fn_idx_out_obj)vt_slot(lsnap, 22))(lsnap, 0, &llm) == S_OK && llm != NULL);
    ULONGLONG ex_off = 0, ex_len = 0;
    CHECK(((fn_get_extent)vt_slot(llm, 5))(llm, 0, &ex_off, &ex_len) == S_OK && ex_off == 8192ULL && ex_len == 65536ULL);

    void *lli = NULL;
    CHECK(((fn_out_obj)vt_slot(llm, 8))(llm, &lli) == S_OK && lli != NULL);
    BYTE dt = 9, dtm = 9;
    BOOL cq = FALSE;
    LPSTR v = NULL, pr = NULL, rv = NULL, sn = NULL;
    UINT bus = 0;
    CHECK(((fn_get_lun_basic)vt_slot(lli, 4))(lli, &dt, &dtm, &cq, &v, &pr, &rv, &sn, &bus) == S_OK);
    CHECK(dt == 0 && dtm == 2 && cq == TRUE && bus == 10);
    CHECK(v && strcmp(v, "VENDOR") == 0 && pr && strcmp(pr, "PROD") == 0 && rv && strcmp(rv, "2.1") == 0 && sn && strcmp(sn, "SER99") == 0);
    pCoTaskMemFree(v); pCoTaskMemFree(pr); pCoTaskMemFree(rv); pCoTaskMemFree(sn);

    ULONG ic_type = 0, ic_cb_p = 0, ic_cb_a = 0;
    BYTE *ic_p = NULL, *ic_a = NULL;
    CHECK(((fn_get_ic)vt_slot(lli, 9))(lli, 0, &ic_type, &ic_cb_p, &ic_p, &ic_cb_a, &ic_a) == S_OK);
    CHECK(ic_type == 2 && ic_cb_p == 3 && ic_cb_a == 4 && memcmp(ic_p, ic_port, 3) == 0 && memcmp(ic_a, ic_addr, 4) == 0);
    pCoTaskMemFree(ic_p); pCoTaskMemFree(ic_a);

    BYTE *out_sdid = NULL;
    CHECK(((fn_get_sdid)vt_slot(lli, 11))(lli, &out_sdid) == S_OK && out_sdid && memcmp(out_sdid, sdid, 16) == 0);
    pCoTaskMemFree(out_sdid);

    /* Delete snapshot description */
    CHECK(((fn_in_guid)vt_slot(loaded, 17))(loaded, snap_id) == S_OK);
    CHECK(((fn_out_uint)vt_slot(loaded, 11))(loaded, &out_cnt) == S_OK && out_cnt == 0);

    pSysFreeString(snap_xml);
    com_release(lli); com_release(llm); com_release(lsnap); com_release(loaded);
    com_release(src_lun); com_release(lm); com_release(sdesc); com_release(sset);

    /* --------------------------------------------------------------------- */
    /* 3. Express Writer + Examine Writer Metadata COM round-trip            */
    /* --------------------------------------------------------------------- */
    fn_create_ew pCreateExpress = GET_RAW(vss, fn_create_ew, "CreateVssExpressWriterInternal");
    fn_create_ewm pCreateExamineInt = GET_RAW(vss, fn_create_ewm, "CreateVssExamineWriterMetadataInternal");
    fn_create_ewm pCreateExamineCpp = GET_RAW(
        vss, fn_create_ewm,
        "?CreateVssExamineWriterMetadata@@YAJPEAGPEAPEAVIVssExamineWriterMetadata@@@Z");
    fn_create_bc pCreateBackup = GET_RAW(vss, fn_create_bc, "CreateVssBackupComponentsInternal");
    CHECK(pCreateExpress && pCreateExamineInt && pCreateExamineCpp && pCreateBackup);

    /* Backup components must NOT fake backups */
    void *bc_out = (void *)(uintptr_t)0x99;
    CHECK(pCreateBackup(&bc_out) == E_NOTIMPL && bc_out == NULL);

    void *ew = NULL;
    CHECK(pCreateExpress(&ew) == S_OK && ew != NULL);
    void *ew_qi = NULL;
    CHECK(com_qi(ew, &LOCAL_IID_IVssExpressWriter, &ew_qi) == S_OK && ew_qi == ew);
    com_release(ew_qi);

    /* Register / Unregister must never mutate host */
    GUID wid = {0xaaaaaaaa, 0xbbbb, 0xcccc, {0xdd, 0xdd, 0xee, 0xee, 0xee, 0xee, 0xee, 0xee}};
    CHECK(((fn_void_hr)vt_slot(ew, 5))(ew) == LOCAL_E_ACCESSDENIED);
    CHECK(((fn_in_guid)vt_slot(ew, 6))(ew, wid) == LOCAL_E_ACCESSDENIED);

    void *cmeta = NULL;
    CHECK(((fn_ew_create_meta)vt_slot(ew, 3))(ew, wid, L"ZeroVssExpress", 3, 4, 2, 0, &cmeta) == S_OK && cmeta != NULL);
    void *cmeta_qi = NULL;
    CHECK(com_qi(cmeta, &LOCAL_IID_IVssCreateExpressWriterMetadata, &cmeta_qi) == S_OK && cmeta_qi == cmeta);
    com_release(cmeta_qi);

    CHECK(((fn_cewm_exclude)vt_slot(cmeta, 3))(cmeta, L"C:\\Temp", L"*.tmp", 1) == S_OK);
    const BYTE icon[4] = {0x12, 0x34, 0x56, 0x78};
    CHECK(((fn_cewm_add_comp)vt_slot(cmeta, 4))(cmeta, 2, L"App\\Main", L"Config", L"Config Files", icon, 4, 0, 1, 1, 1, 0) == LOCAL_VSS_E_NOT_SUPPORTED);
    CHECK(((fn_cewm_add_comp)vt_slot(cmeta, 4))(cmeta, 2, L"App\\Main", L"Config", L"Config Files", icon, 4, 0, 0, 1, 1, 0x10) == S_OK);
    CHECK(((fn_cewm_add_files)vt_slot(cmeta, 5))(cmeta, L"App\\Main", L"Config", L"C:\\App", L"*.cfg", 1, NULL, 0x0F0F) == S_OK);
    GUID dep_wid = {0x12345678, 0x1234, 0x5678, {0x9a, 0xbc, 0xde, 0xf0, 0x12, 0x34, 0x56, 0x78}};
    CHECK(((fn_cewm_add_dep)vt_slot(cmeta, 7))(cmeta, L"App\\Main", L"Config", dep_wid, NULL, L"Core") == S_OK);
    CHECK(((fn_cewm_set_rm)vt_slot(cmeta, 6))(cmeta, 2, NULL, NULL, 3, 0) == LOCAL_VSS_E_NOT_SUPPORTED);
    CHECK(((fn_cewm_set_rm)vt_slot(cmeta, 6))(cmeta, 2, NULL, NULL, 1, 1) == S_OK);
    CHECK(((fn_cewm_set_schema)vt_slot(cmeta, 8))(cmeta, 0x15) == S_OK);

    WCHAR *wm_xml = NULL;
    CHECK(((fn_out_bstr)vt_slot(cmeta, 9))(cmeta, &wm_xml) == S_OK && wm_xml != NULL);
    CHECK(((fn_ew_load_meta)vt_slot(ew, 4))(ew, wm_xml, 0) == S_OK);

    void *ex = (void *)(uintptr_t)0x77;
    CHECK(pCreateExamineInt(L"<WRONG/>", &ex) == LOCAL_VSS_E_INVALID_XML_DOCUMENT && ex == NULL);
    CHECK(pCreateExamineCpp(wm_xml, &ex) == S_OK && ex != NULL);

    void *ex_qi = NULL;
    CHECK(com_qi(ex, &LOCAL_IID_IVssExamineWriterMetadata, &ex_qi) == S_OK && ex_qi == ex);
    com_release(ex_qi);
    CHECK(com_qi(ex, &LOCAL_IID_IVssExamineWriterMetadataEx, &ex_qi) == S_OK && ex_qi == ex);
    com_release(ex_qi);
    CHECK(com_qi(ex, &LOCAL_IID_IVssExamineWriterMetadataEx2, &ex_qi) == S_OK && ex_qi == ex);
    com_release(ex_qi);

    GUID out_inst, out_wid;
    WCHAR *out_wname = NULL, *out_iname = NULL;
    UINT out_usage = 0, out_src = 0;
    CHECK(((fn_ewm_get_id)vt_slot(ex, 3))(ex, &out_inst, &out_wid, &out_wname, &out_usage, &out_src) == S_OK);
    CHECK(guid_eq(&out_wid, &wid) && out_wname && wcscmp(out_wname, L"ZeroVssExpress") == 0 && out_usage == 3 && out_src == 3);
    pSysFreeString(out_wname);

    CHECK(((fn_ewm_get_id_ex)vt_slot(ex, 14))(ex, &out_inst, &out_wid, &out_wname, &out_iname, &out_usage, &out_src) == S_OK);
    CHECK(out_wname && wcscmp(out_wname, L"ZeroVssExpress") == 0 && out_iname == NULL);
    pSysFreeString(out_wname);

    DWORD maj = 0, min = 0, schema = 0;
    CHECK(((fn_ewm_get_ver)vt_slot(ex, 15))(ex, &maj, &min) == S_OK && maj == 4 && min == 2);
    CHECK(((fn_ewm_get_dword)vt_slot(ex, 10))(ex, &schema) == S_OK && schema == 0x15);

    UINT c_inc = 9, c_exc = 9, c_cmp = 9;
    CHECK(((fn_ewm_counts)vt_slot(ex, 4))(ex, &c_inc, &c_exc, &c_cmp) == S_OK && c_inc == 0 && c_exc == 1 && c_cmp == 1);

    UINT rm_m = 0, rm_wr = 0, rm_maps = 9;
    WCHAR *rm_svc = NULL, *rm_up = NULL;
    BYTE reboot_guard[3] = {0x66, 0x00, 0x66};
    CHECK(((fn_ewm_get_rm)vt_slot(ex, 8))(ex, &rm_m, &rm_svc, &rm_up, &rm_wr, reboot_guard + 1, &rm_maps) == S_OK);
    CHECK(rm_m == 2 && rm_wr == 1 && rm_maps == 0 && reboot_guard[0] == 0x66 && reboot_guard[1] == 1 && reboot_guard[2] == 0x66);

    void *comp = NULL;
    CHECK(((fn_idx_out_obj)vt_slot(ex, 7))(ex, 0, &comp) == S_OK && comp != NULL);
    LOCAL_VSS_COMPONENTINFO *info = NULL;
    CHECK(((fn_wmc_get_info)vt_slot(comp, 3))(comp, &info) == S_OK && info != NULL);
    CHECK(info->type == 2 && info->bstrLogicalPath && wcscmp(info->bstrLogicalPath, L"App\\Main") == 0);
    CHECK(info->bstrComponentName && wcscmp(info->bstrComponentName, L"Config") == 0);
    CHECK(info->bstrCaption && wcscmp(info->bstrCaption, L"Config Files") == 0);
    CHECK(info->cbIcon == 4 && info->pbIcon && memcmp(info->pbIcon, icon, 4) == 0);
    CHECK(info->bRestoreMetadata == 0 && info->bNotifyOnBackupComplete == 0 && info->bSelectable == 1 && info->bSelectableForRestore == 1);
    CHECK(info->dwComponentFlags == 0x10 && info->cFileCount == 1 && info->cDatabases == 0 && info->cLogFiles == 0 && info->cDependencies == 1);
    CHECK(((fn_wmc_free_info)vt_slot(comp, 4))(comp, info) == S_OK);

    void *fd = NULL;
    CHECK(((fn_idx_out_obj)vt_slot(comp, 5))(comp, 0, &fd) == S_OK && fd != NULL);
    WCHAR *fd_p = NULL, *fd_s = NULL;
    BYTE rec_guard[3] = {0x22, 0x00, 0x22};
    DWORD fd_mask = 0;
    CHECK(((fn_out_bstr)vt_slot(fd, 3))(fd, &fd_p) == S_OK && fd_p && wcscmp(fd_p, L"C:\\App") == 0);
    CHECK(((fn_out_bstr)vt_slot(fd, 4))(fd, &fd_s) == S_OK && fd_s && wcscmp(fd_s, L"*.cfg") == 0);
    CHECK(((fn_out_bool)vt_slot(fd, 5))(fd, rec_guard + 1) == S_OK && rec_guard[0] == 0x22 && rec_guard[1] == 1 && rec_guard[2] == 0x22);
    CHECK(((fn_ewm_get_dword)vt_slot(fd, 7))(fd, &fd_mask) == S_OK && fd_mask == 0x0F0F);
    pSysFreeString(fd_p); pSysFreeString(fd_s);

    void *dep = NULL;
    CHECK(((fn_idx_out_obj)vt_slot(comp, 8))(comp, 0, &dep) == S_OK && dep != NULL);
    GUID out_dep_wid;
    WCHAR *out_dep_cn = NULL;
    CHECK(((fn_out_guid)vt_slot(dep, 3))(dep, &out_dep_wid) == S_OK && guid_eq(&out_dep_wid, &dep_wid));
    CHECK(((fn_out_bstr)vt_slot(dep, 5))(dep, &out_dep_cn) == S_OK && out_dep_cn && wcscmp(out_dep_cn, L"Core") == 0);
    pSysFreeString(out_dep_cn);

    pSysFreeString(wm_xml);
    com_release(dep); com_release(fd); com_release(comp);
    com_release(ex); com_release(cmeta); com_release(ew);

    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(oleaut));
    CHECK(FreeLibrary(vss));

    puts("PASS zero_vss53");
    return 0;
}
