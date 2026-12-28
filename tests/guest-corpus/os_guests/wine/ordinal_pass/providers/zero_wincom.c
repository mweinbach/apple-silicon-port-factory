// Guest-local verification for combase.dll (CoGetModuleType, CoGetClassVersion,
// CLSIDFromOle1Class) and ole32.dll (WriteOleStg, ReadOleStg).
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oleidl.h>
#include <wtypes.h>
#include <stddef.h>

_Static_assert(sizeof(uCLSSPEC) == 40, "Win64 uCLSSPEC size");
_Static_assert(offsetof(uCLSSPEC, tyspec) == 0, "uCLSSPEC tyspec offset");
_Static_assert(offsetof(uCLSSPEC, tagged_union) == 8, "uCLSSPEC tagged_union offset");

static const GUID MY_IID_IUnknown =
    { 0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID MY_IID_IOleLink =
    { 0x0000011d, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };

typedef HRESULT (WINAPI *co_get_module_type_fn)(LPCWSTR, int *);
typedef HRESULT (WINAPI *co_get_class_version_fn)(const uCLSSPEC *, DWORD *, DWORD *);
typedef HRESULT (WINAPI *clsid_from_ole1_fn)(LPCWSTR, LPCLSID, BOOL);
typedef HRESULT (WINAPI *write_ole_stg_fn)(IStorage *, IOleObject *, DWORD, IStream **);
typedef HRESULT (WINAPI *read_ole_stg_fn)(IStorage *, DWORD *, DWORD *, DWORD *, IMoniker **, IStream **);

typedef BOOL (WINAPI *co_is_ole1_fn)(REFCLSID);
typedef HRESULT (WINAPI *co_create_guid_fn)(GUID *);
typedef int (WINAPI *str_from_guid2_fn)(REFGUID, LPOLESTR, int);
typedef HRESULT (WINAPI *stg_create_docfile_fn)(LPCWSTR, DWORD, DWORD, IStorage **);
typedef HRESULT (WINAPI *set_convert_stg_fn)(IStorage *, BOOL);
typedef HRESULT (WINAPI *set_doc_bit_stg_fn)(IStorage *, BOOL);
typedef HRESULT (WINAPI *get_doc_bit_stg_fn)(IStorage *);
typedef HRESULT (WINAPI *create_file_moniker_fn)(LPCOLESTR, IMoniker **);

typedef LSTATUS (WINAPI *reg_create_key_ex_w_fn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, const SECURITY_ATTRIBUTES *, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *reg_set_value_ex_w_fn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *reg_close_key_fn)(HKEY);
typedef LSTATUS (WINAPI *reg_delete_tree_w_fn)(HKEY, LPCWSTR);

static reg_create_key_ex_w_fn pRegCreateKeyExW = NULL;
static reg_set_value_ex_w_fn pRegSetValueExW = NULL;
static reg_close_key_fn pRegCloseKey = NULL;
static reg_delete_tree_w_fn pRegDeleteTreeW = NULL;

static void wr16(BYTE *p, WORD v) {
    p[0] = (BYTE)(v & 0xff);
    p[1] = (BYTE)((v >> 8) & 0xff);
}

static void wr32(BYTE *p, DWORD v) {
    p[0] = (BYTE)(v & 0xff);
    p[1] = (BYTE)((v >> 8) & 0xff);
    p[2] = (BYTE)((v >> 16) & 0xff);
    p[3] = (BYTE)((v >> 24) & 0xff);
}

static void join_w2(WCHAR *dst, size_t cap, LPCWSTR a, LPCWSTR b) {
    size_t la = wcslen(a), lb = wcslen(b);
    if (la + lb + 1 > cap) return;
    memcpy(dst, a, la * sizeof(WCHAR));
    memcpy(dst + la, b, (lb + 1) * sizeof(WCHAR));
}

static void join_w3(WCHAR *dst, size_t cap, LPCWSTR a, LPCWSTR b, LPCWSTR c) {
    size_t la = wcslen(a), lb = wcslen(b), lc = wcslen(c);
    if (la + lb + lc + 1 > cap) return;
    memcpy(dst, a, la * sizeof(WCHAR));
    memcpy(dst + la, b, lb * sizeof(WCHAR));
    memcpy(dst + la + lb, c, (lc + 1) * sizeof(WCHAR));
}

static BOOL write_file_bytes(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static BOOL write_minimal_pe(LPCWSTR path, WORD machine, BOOL with_version, DWORD ver_ms, DWORD ver_ls) {
    BOOL is_64 = (machine == 0x8664 || machine == 0x0200 || machine == 0xaa64);
    WORD opt_size = is_64 ? 240 : 224;
    DWORD pe_off = 0x80;
    DWORD opt_off = pe_off + 24;
    DWORD sec_off = opt_off + opt_size;
    DWORD rsrc_raw_off = 0x200;
    DWORD rsrc_rva = 0x1000;

    BYTE pe[0x400];
    memset(pe, 0, sizeof(pe));
    pe[0] = 'M';
    pe[1] = 'Z';
    wr32(pe + 60, pe_off);
    pe[pe_off + 0] = 'P';
    pe[pe_off + 1] = 'E';
    wr16(pe + pe_off + 4, machine);
    wr16(pe + pe_off + 6, 1);
    wr16(pe + pe_off + 20, opt_size);
    wr16(pe + opt_off, is_64 ? 0x20b : 0x10b);

    DWORD dir_off = opt_off + (is_64 ? 112 : 96);
    wr32(pe + dir_off - 4, 16);

    DWORD rsrc_len = 0;
    if (with_version) {
        BYTE *rsrc = pe + rsrc_raw_off;
        // 3-level RT_VERSION (16) -> ID 1 -> Lang 0x0409 -> DataEntry @ 72 -> Blob @ 88
        wr16(rsrc + 0 + 14, 1);
        wr32(rsrc + 0 + 16, 16);
        wr32(rsrc + 0 + 20, 0x80000000u | 24u);

        wr16(rsrc + 24 + 14, 1);
        wr32(rsrc + 24 + 16, 1);
        wr32(rsrc + 24 + 20, 0x80000000u | 48u);

        wr16(rsrc + 48 + 14, 1);
        wr32(rsrc + 48 + 16, 0x0409);
        wr32(rsrc + 48 + 20, 72u);

        // VS_VERSION_INFO node (6-byte header + 32-byte UTF-16 key + 2-byte pad + 52-byte VS_FIXEDFILEINFO = 92 bytes)
        BYTE *blob = rsrc + 88;
        const char key[] = "VS_VERSION_INFO";
        wr16(blob + 0, 92);
        wr16(blob + 2, 52);
        wr16(blob + 4, 0);
        for (DWORD i = 0; i < sizeof(key); ++i) {
            wr16(blob + 6 + i * 2, (WORD)(unsigned char)key[i]);
        }
        BYTE *fixed = blob + 40;
        wr32(fixed + 0, 0xfeef04bdu);
        wr32(fixed + 8, ver_ms);
        wr32(fixed + 12, ver_ls);

        wr32(rsrc + 72 + 0, rsrc_rva + 88u);
        wr32(rsrc + 72 + 4, 92u);

        rsrc_len = 88u + 92u;
        wr32(pe + dir_off + 16, rsrc_rva);
        wr32(pe + dir_off + 20, rsrc_len);
    }

    memcpy(pe + sec_off, ".rsrc", 5);
    wr32(pe + sec_off + 8, 0x200);
    wr32(pe + sec_off + 12, rsrc_rva);
    wr32(pe + sec_off + 16, 0x200);
    wr32(pe + sec_off + 20, rsrc_raw_off);

    return write_file_bytes(path, pe, sizeof(pe));
}

static BOOL set_hkcr_str(LPCWSTR subkey, LPCWSTR value_name, LPCWSTR value) {
    HKEY key = NULL;
    if (pRegCreateKeyExW(HKEY_CLASSES_ROOT, subkey, 0, NULL, 0, KEY_WRITE, NULL, &key, NULL) != 0 || !key) {
        return FALSE;
    }
    DWORD bytes = (DWORD)((wcslen(value) + 1) * sizeof(WCHAR));
    LSTATUS st = pRegSetValueExW(key, value_name, 0, REG_SZ, (const BYTE *)value, bytes);
    pRegCloseKey(key);
    return st == 0;
}

typedef struct {
    IOleLinkVtbl *lpVtbl;
    ULONG refs;
    DWORD update_opt;
    IMoniker *moniker;
} MockLink;

static HRESULT STDMETHODCALLTYPE mock_qi(IOleLink *iface, REFIID riid, void **out) {
    MockLink *self = (MockLink *)iface;
    if (!out) return E_POINTER;
    if (memcmp(riid, &MY_IID_IUnknown, sizeof(GUID)) == 0 ||
        memcmp(riid, &MY_IID_IOleLink, sizeof(GUID)) == 0) {
        self->refs++;
        *out = self;
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE mock_addref(IOleLink *iface) {
    MockLink *self = (MockLink *)iface;
    return ++self->refs;
}

static ULONG STDMETHODCALLTYPE mock_release(IOleLink *iface) {
    MockLink *self = (MockLink *)iface;
    return --self->refs;
}

static HRESULT STDMETHODCALLTYPE mock_set_opt(IOleLink *iface, DWORD opt) {
    (void)iface;
    (void)opt;
    return E_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE mock_get_opt(IOleLink *iface, DWORD *out) {
    MockLink *self = (MockLink *)iface;
    if (!out) return E_POINTER;
    *out = self->update_opt;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE mock_set_mk(IOleLink *iface, IMoniker *mk, REFCLSID clsid) {
    (void)iface;
    (void)mk;
    (void)clsid;
    return E_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE mock_get_mk(IOleLink *iface, IMoniker **out) {
    MockLink *self = (MockLink *)iface;
    if (!out) return E_POINTER;
    if (!self->moniker) {
        *out = NULL;
        return E_FAIL;
    }
    self->moniker->lpVtbl->AddRef(self->moniker);
    *out = self->moniker;
    return S_OK;
}

static IOleLinkVtbl g_mock_link_vtbl = {
    mock_qi,
    mock_addref,
    mock_release,
    mock_set_opt,
    mock_get_opt,
    mock_set_mk,
    mock_get_mk,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL
};

int main(void) {
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    HMODULE advapi32 = LoadLibraryW(L"advapi32.dll");
    CHECK(combase && ole32 && advapi32);

    co_get_module_type_fn pGetModuleType =
        (co_get_module_type_fn)(void *)GetProcAddress(combase, "CoGetModuleType");
    co_get_class_version_fn pGetClassVersion =
        (co_get_class_version_fn)(void *)GetProcAddress(combase, "CoGetClassVersion");
    clsid_from_ole1_fn pClsidFromOle1 =
        (clsid_from_ole1_fn)(void *)GetProcAddress(combase, "CLSIDFromOle1Class");
    co_is_ole1_fn pIsOle1 =
        (co_is_ole1_fn)(void *)GetProcAddress(combase, "CoIsOle1Class");
    CHECK(pGetModuleType && pGetClassVersion && pClsidFromOle1 && pIsOle1);

    write_ole_stg_fn pWriteOleStg =
        (write_ole_stg_fn)(void *)GetProcAddress(ole32, "WriteOleStg");
    read_ole_stg_fn pReadOleStg =
        (read_ole_stg_fn)(void *)GetProcAddress(ole32, "ReadOleStg");
    co_create_guid_fn pCoCreateGuid =
        (co_create_guid_fn)(void *)GetProcAddress(ole32, "CoCreateGuid");
    str_from_guid2_fn pStringFromGUID2 =
        (str_from_guid2_fn)(void *)GetProcAddress(ole32, "StringFromGUID2");
    stg_create_docfile_fn pStgCreateDocfile =
        (stg_create_docfile_fn)(void *)GetProcAddress(ole32, "StgCreateDocfile");
    set_convert_stg_fn pSetConvertStg =
        (set_convert_stg_fn)(void *)GetProcAddress(ole32, "SetConvertStg");
    set_doc_bit_stg_fn pSetDocumentBitStg =
        (set_doc_bit_stg_fn)(void *)GetProcAddress(ole32, "SetDocumentBitStg");
    get_doc_bit_stg_fn pGetDocumentBitStg =
        (get_doc_bit_stg_fn)(void *)GetProcAddress(ole32, "GetDocumentBitStg");
    create_file_moniker_fn pCreateFileMoniker =
        (create_file_moniker_fn)(void *)GetProcAddress(ole32, "CreateFileMoniker");
    CHECK(pWriteOleStg && pReadOleStg && pCoCreateGuid && pStringFromGUID2 &&
          pStgCreateDocfile && pSetConvertStg && pSetDocumentBitStg &&
          pGetDocumentBitStg && pCreateFileMoniker);

    pRegCreateKeyExW = (reg_create_key_ex_w_fn)(void *)GetProcAddress(advapi32, "RegCreateKeyExW");
    pRegSetValueExW = (reg_set_value_ex_w_fn)(void *)GetProcAddress(advapi32, "RegSetValueExW");
    pRegCloseKey = (reg_close_key_fn)(void *)GetProcAddress(advapi32, "RegCloseKey");
    pRegDeleteTreeW = (reg_delete_tree_w_fn)(void *)GetProcAddress(advapi32, "RegDeleteTreeW");
    CHECK(pRegCreateKeyExW && pRegSetValueExW && pRegCloseKey && pRegDeleteTreeW);

    WCHAR tmp_dir[MAX_PATH];
    DWORD tmp_len = GetTempPathW(MAX_PATH, tmp_dir);
    CHECK(tmp_len > 0 && tmp_len < MAX_PATH - 64);

    WCHAR path_x86[MAX_PATH], path_x64[MAX_PATH], path_nover[MAX_PATH], path_bad[MAX_PATH], path_missing[MAX_PATH];
    join_w2(path_x86, MAX_PATH, tmp_dir, L"zero_wincom_x86.dll");
    join_w2(path_x64, MAX_PATH, tmp_dir, L"zero_wincom_x64.dll");
    join_w2(path_nover, MAX_PATH, tmp_dir, L"zero_wincom_nover.dll");
    join_w2(path_bad, MAX_PATH, tmp_dir, L"zero_wincom_bad.bin");
    join_w2(path_missing, MAX_PATH, tmp_dir, L"zero_wincom_missing.dll");

    const DWORD want_ms = (5u << 16) | 2u;
    const DWORD want_ls = (9u << 16) | 77u;
    CHECK(write_minimal_pe(path_x86, 0x014c, FALSE, 0, 0));
    CHECK(write_minimal_pe(path_x64, 0x8664, TRUE, want_ms, want_ls));
    CHECK(write_minimal_pe(path_nover, 0x8664, FALSE, 0, 0));
    const BYTE garbage[] = "not a PE file";
    CHECK(write_file_bytes(path_bad, garbage, (DWORD)(sizeof(garbage) - 1)));
    DeleteFileW(path_missing);

    // 1. CoGetModuleType
    BYTE mod_raw[6];
    memset(mod_raw, 0x5a, sizeof(mod_raw));
    int *p_mod = (int *)(mod_raw + 1);
    CHECK(pGetModuleType(NULL, p_mod) == E_INVALIDARG);
    CHECK(pGetModuleType(path_x64, NULL) == E_INVALIDARG);
    CHECK(pGetModuleType(L"", p_mod) == E_INVALIDARG);
    CHECK(pGetModuleType(path_x86, p_mod) == S_OK);
    CHECK(*p_mod == 1);
    CHECK(pGetModuleType(path_x64, p_mod) == S_OK);
    CHECK(*p_mod == 2);
    CHECK(mod_raw[0] == 0x5a && mod_raw[5] == 0x5a);
    CHECK(pGetModuleType(path_bad, p_mod) == HRESULT_FROM_WIN32(ERROR_BAD_EXE_FORMAT));
    CHECK(*p_mod == 0);
    CHECK(pGetModuleType(path_missing, p_mod) == HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND));

    // Also verify running x64 guest image itself reports module type 2.
    WCHAR self_path[MAX_PATH];
    DWORD self_len = GetModuleFileNameW(NULL, self_path, MAX_PATH);
    CHECK(self_len > 0 && self_len < MAX_PATH);
    CHECK(pGetModuleType(self_path, p_mod) == S_OK && *p_mod == 2);

    // 2. CoGetClassVersion (TYSPEC_CLSID, PROGID, FILEEXT, MIMETYPE, FILENAME, negative)
    GUID test_clsid;
    CHECK(pCoCreateGuid(&test_clsid) == S_OK);
    WCHAR clsid_str[64];
    CHECK(pStringFromGUID2(&test_clsid, clsid_str, 64) > 0);

    WCHAR key_clsid_root[128], key_inproc[160], server_val[MAX_PATH + 32];
    join_w2(key_clsid_root, 128, L"CLSID\\", clsid_str);
    join_w3(key_inproc, 160, L"CLSID\\", clsid_str, L"\\InprocServer32");
    join_w3(server_val, MAX_PATH + 32, L"\"", path_x64, L"\" /inproc");
    const WCHAR *progid = L"ZeroWinCom.TestClass.1";
    const WCHAR *progid_clsid_key = L"ZeroWinCom.TestClass.1\\CLSID";
    const WCHAR *ext = L".zwincom";
    const WCHAR *mime = L"application/x-zero-wincom";
    const WCHAR *mime_key = L"MIME\\Database\\Content Type\\application/x-zero-wincom";

    CHECK(set_hkcr_str(key_inproc, NULL, server_val));
    CHECK(set_hkcr_str(progid_clsid_key, NULL, clsid_str));
    CHECK(set_hkcr_str(ext, NULL, progid));
    CHECK(set_hkcr_str(mime_key, L"CLSID", clsid_str));

    BYTE ms_raw[6], ls_raw[6];
    memset(ms_raw, 0x33, sizeof(ms_raw));
    memset(ls_raw, 0x44, sizeof(ls_raw));
    DWORD *p_ms = (DWORD *)(ms_raw + 1);
    DWORD *p_ls = (DWORD *)(ls_raw + 1);

    BYTE spec_raw[sizeof(uCLSSPEC) + 2];
    memset(spec_raw, 0x77, sizeof(spec_raw));
    uCLSSPEC *spec = (uCLSSPEC *)(spec_raw + 1);

    CHECK(pGetClassVersion(NULL, p_ms, p_ls) == E_INVALIDARG);
    CHECK(pGetClassVersion(spec, NULL, p_ls) == E_INVALIDARG);
    CHECK(pGetClassVersion(spec, p_ms, NULL) == E_INVALIDARG);

    // TYSPEC_CLSID (unaligned input + outputs)
    memset(spec, 0, sizeof(uCLSSPEC));
    spec->tyspec = TYSPEC_CLSID;
    spec->tagged_union.clsid = test_clsid;
    CHECK(pGetClassVersion(spec, p_ms, p_ls) == S_OK);
    CHECK(*p_ms == want_ms && *p_ls == want_ls);
    CHECK(ms_raw[0] == 0x33 && ms_raw[5] == 0x33 && ls_raw[0] == 0x44 && ls_raw[5] == 0x44);

    // TYSPEC_PROGID
    memset(spec, 0, sizeof(uCLSSPEC));
    spec->tyspec = TYSPEC_PROGID;
    spec->tagged_union.pProgId = (LPOLESTR)progid;
    CHECK(pGetClassVersion(spec, p_ms, p_ls) == S_OK);
    CHECK(*p_ms == want_ms && *p_ls == want_ls);

    // TYSPEC_FILEEXT
    memset(spec, 0, sizeof(uCLSSPEC));
    spec->tyspec = TYSPEC_FILEEXT;
    spec->tagged_union.pFileExt = (LPOLESTR)ext;
    CHECK(pGetClassVersion(spec, p_ms, p_ls) == S_OK);
    CHECK(*p_ms == want_ms && *p_ls == want_ls);

    // TYSPEC_MIMETYPE
    memset(spec, 0, sizeof(uCLSSPEC));
    spec->tyspec = TYSPEC_MIMETYPE;
    spec->tagged_union.pMimeType = (LPOLESTR)mime;
    CHECK(pGetClassVersion(spec, p_ms, p_ls) == S_OK);
    CHECK(*p_ms == want_ms && *p_ls == want_ls);

    // TYSPEC_FILENAME with version & without version
    memset(spec, 0, sizeof(uCLSSPEC));
    spec->tyspec = TYSPEC_FILENAME;
    spec->tagged_union.pFileName = path_x64;
    CHECK(pGetClassVersion(spec, p_ms, p_ls) == S_OK);
    CHECK(*p_ms == want_ms && *p_ls == want_ls);

    spec->tagged_union.pFileName = path_nover;
    CHECK(pGetClassVersion(spec, p_ms, p_ls) == S_OK);
    CHECK(*p_ms == 0 && *p_ls == 0);

    spec->tagged_union.pFileName = path_bad;
    CHECK(pGetClassVersion(spec, p_ms, p_ls) == HRESULT_FROM_WIN32(ERROR_BAD_EXE_FORMAT));

    // Negative tyspecs
    memset(spec, 0, sizeof(uCLSSPEC));
    spec->tyspec = TYSPEC_PACKAGENAME;
    CHECK(pGetClassVersion(spec, p_ms, p_ls) == REGDB_E_CLASSNOTREG);
    spec->tyspec = 42;
    CHECK(pGetClassVersion(spec, p_ms, p_ls) == E_INVALIDARG);
    CHECK(spec_raw[0] == 0x77 && spec_raw[sizeof(uCLSSPEC) + 1] == 0x77);

    // 3. CLSIDFromOle1Class
    BYTE guid_raw[sizeof(GUID) + 2];
    memset(guid_raw, 0xaa, sizeof(guid_raw));
    GUID *p_guid = (GUID *)(guid_raw + 1);

    CHECK(pClsidFromOle1(NULL, p_guid, FALSE) == E_INVALIDARG);
    CHECK(pClsidFromOle1(L"PBrush", NULL, FALSE) == E_INVALIDARG);
    CHECK(pClsidFromOle1(L"", p_guid, FALSE) == CO_E_CLASSSTRING);

    // Built-in OLE 1 classes (case-insensitive)
    CHECK(pClsidFromOle1(L"pbrush", p_guid, FALSE) == S_OK);
    CHECK(p_guid->Data1 == 0x0003000aU && pIsOle1(p_guid) == TRUE);
    CHECK(pClsidFromOle1(L"WordDocument", p_guid, FALSE) == S_OK);
    CHECK(p_guid->Data1 == 0x00030003U && pIsOle1(p_guid) == TRUE);
    CHECK(guid_raw[0] == 0xaa && guid_raw[sizeof(GUID) + 1] == 0xaa);

    // Registered HKCR\<name>\CLSID
    CHECK(pClsidFromOle1(progid, p_guid, FALSE) == S_OK);
    CHECK(memcmp(p_guid, &test_clsid, sizeof(GUID)) == 0);

    // Registered OLE 1 server without CLSID: fails with FALSE, assigns and persists with TRUE
    const WCHAR *ole1_cls = L"ZeroWinComOle1Srv";
    const WCHAR *ole1_srv_key = L"ZeroWinComOle1Srv\\protocol\\StdFileEditing\\server";
    CHECK(pClsidFromOle1(ole1_cls, p_guid, TRUE) == CO_E_CLASSSTRING);
    CHECK(set_hkcr_str(ole1_srv_key, NULL, path_x64));
    CHECK(pClsidFromOle1(ole1_cls, p_guid, FALSE) == CO_E_CLASSSTRING);
    CHECK(pClsidFromOle1(ole1_cls, p_guid, TRUE) == S_OK);
    GUID assigned_ole1 = *p_guid;
    GUID zero_guid;
    memset(&zero_guid, 0, sizeof(zero_guid));
    CHECK(memcmp(&assigned_ole1, &zero_guid, sizeof(GUID)) != 0);
    memset(p_guid, 0, sizeof(GUID));
    CHECK(pClsidFromOle1(ole1_cls, p_guid, FALSE) == S_OK);
    CHECK(memcmp(p_guid, &assigned_ole1, sizeof(GUID)) == 0);

    WCHAR assigned_str[64], assigned_clsid_key[128];
    CHECK(pStringFromGUID2(&assigned_ole1, assigned_str, 64) > 0);
    join_w2(assigned_clsid_key, 128, L"CLSID\\", assigned_str);

    // 4. WriteOleStg & ReadOleStg
    IStorage *stg = NULL;
    CHECK(pStgCreateDocfile(NULL, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE | STGM_DELETEONRELEASE, 0, &stg) == S_OK && stg);
    CHECK(pWriteOleStg(NULL, NULL, 0, NULL) == E_INVALIDARG);
    CHECK(pReadOleStg(NULL, NULL, NULL, NULL, NULL, NULL) == E_INVALIDARG);
    CHECK(pReadOleStg(stg, NULL, NULL, NULL, NULL, NULL) == STG_E_FILENOTFOUND);
    CHECK(pWriteOleStg(stg, NULL, 0, (IStream **)(ULONG_PTR)1) == E_POINTER);
    CHECK(pReadOleStg(stg, (DWORD *)(ULONG_PTR)1, NULL, NULL, NULL, NULL) == E_POINTER);

    CHECK(pSetConvertStg(stg, TRUE) == S_OK);
    CHECK(pSetDocumentBitStg(stg, TRUE) == S_OK);

    IMoniker *file_mk = NULL;
    CHECK(pCreateFileMoniker(L"C:\\Temp\\zero_wincom_link.dat", &file_mk) == S_OK && file_mk);

    MockLink mock;
    mock.lpVtbl = &g_mock_link_vtbl;
    mock.refs = 1;
    mock.update_opt = OLEUPDATE_ONCALL;
    mock.moniker = file_mk;

    IStream *wstm = NULL;
    CHECK(pWriteOleStg(stg, (IOleObject *)&mock, 0x2468ace0u, &wstm) == S_OK && wstm);
    CHECK(mock.refs == 1);
    const BYTE tail[4] = { 'Z', 'W', 'C', '!' };
    ULONG bw = 0;
    CHECK(wstm->lpVtbl->Write(wstm, tail, 4, &bw) == S_OK && bw == 4);
    wstm->lpVtbl->Release(wstm);
    CHECK(pGetDocumentBitStg(stg) == S_OK);

    BYTE fl_raw[6], opt_raw[6], res_raw[6], mk_raw[10], st_raw[10];
    memset(fl_raw, 0x11, sizeof(fl_raw));
    memset(opt_raw, 0x22, sizeof(opt_raw));
    memset(res_raw, 0x33, sizeof(res_raw));
    memset(mk_raw, 0x44, sizeof(mk_raw));
    memset(st_raw, 0x55, sizeof(st_raw));
    DWORD *p_fl = (DWORD *)(fl_raw + 1);
    DWORD *p_opt = (DWORD *)(opt_raw + 1);
    DWORD *p_res = (DWORD *)(res_raw + 1);
    IMoniker **p_mk = (IMoniker **)(mk_raw + 1);
    IStream **p_st = (IStream **)(st_raw + 1);

    CHECK(pReadOleStg(stg, p_fl, p_opt, p_res, p_mk, p_st) == S_OK);
    CHECK(*p_fl == (1u | 4u | 8u));
    CHECK(*p_opt == OLEUPDATE_ONCALL);
    CHECK(*p_res == 0x2468ace0u);
    CHECK(*p_mk != NULL && *p_st != NULL);
    CHECK(fl_raw[0] == 0x11 && fl_raw[5] == 0x11);
    CHECK(opt_raw[0] == 0x22 && opt_raw[5] == 0x22);
    CHECK(res_raw[0] == 0x33 && res_raw[5] == 0x33);
    CHECK(mk_raw[0] == 0x44 && mk_raw[9] == 0x44);
    CHECK(st_raw[0] == 0x55 && st_raw[9] == 0x55);

    BYTE tail_out[4] = {0};
    ULONG br = 0;
    CHECK((*p_st)->lpVtbl->Read(*p_st, tail_out, 4, &br) == S_OK && br == 4);
    CHECK(memcmp(tail_out, tail, 4) == 0);
    (*p_mk)->lpVtbl->Release(*p_mk);
    (*p_st)->lpVtbl->Release(*p_st);
    file_mk->lpVtbl->Release(file_mk);
    stg->lpVtbl->Release(stg);

    // Cleanup guest registry keys & temp files
    pRegDeleteTreeW(HKEY_CLASSES_ROOT, key_clsid_root);
    pRegDeleteTreeW(HKEY_CLASSES_ROOT, progid);
    pRegDeleteTreeW(HKEY_CLASSES_ROOT, ext);
    pRegDeleteTreeW(HKEY_CLASSES_ROOT, mime_key);
    pRegDeleteTreeW(HKEY_CLASSES_ROOT, ole1_cls);
    pRegDeleteTreeW(HKEY_CLASSES_ROOT, assigned_clsid_key);
    DeleteFileW(path_x86);
    DeleteFileW(path_x64);
    DeleteFileW(path_nover);
    DeleteFileW(path_bad);

    puts("PASS zero_wincom");
    return 0;
}
