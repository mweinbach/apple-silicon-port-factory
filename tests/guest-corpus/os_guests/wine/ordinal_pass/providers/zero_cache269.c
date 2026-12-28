// Dynamic Win64 guest test for windows.storage.dll cache export:
//   - GetCachedFileUpdateInformation (named + ordinal #938)
//     HRESULT WINAPI GetCachedFileUpdateInformation(
//         IShellItem *psi, HSTRING *phstrContentId, HSTRING *phstrAppId);
//
// Exercises:
//   - Named + ordinal #938 resolution on windows.storage.dll (identical entry point)
//   - Real propsys.dll!PSCreateMemoryPropertyStore serialization (INamedPropertyStore
//     + IPersistSerializedPropStorage::GetPropertyStorage) embedded inside a
//     0xBEEF0023 (IDLHID_FILE_UPDATE_INFORMATION) hidden PIDL block
//   - Real shell32.dll!SHCreateItemFromIDList IShellItem with multi-item FS PIDL
//     (0xBEEF0004 FileStructW + decoy 0xBEEF0019 + 0xBEEF0023 + trailing 0xBEEF0099)
//     in retail ILAppendHiddenID trailer format and without internal trailer
//   - Real combase.dll HSTRING inspection & cleanup (WindowsGetStringRawBuffer,
//     WindowsGetStringLen, WindowsDeleteString)
//   - Case-insensitive named keys, Unicode UTF-16 content, partial output requests,
//     and NULL/NULL validation mode
//   - Custom guest COM objects: IPersistIDList, IPersistFolder2, IFolderView ->
//     IShellFolder, and IUnknown-only
//   - Negative & adversarial cases: NULL/invalid psi, non-exec/tampered vtables,
//     empty/plain/parent-only/bad-signature PIDLs, corrupt [MS-PROPSTORE] & trailing
//     garbage, missing/wrong-type/empty ContentId & AppId with atomic rollback,
//     unaligned out buffers with canaries, overlapping out slots, psi-header overlap,
//     0x4000 PAGE_NOACCESS / PAGE_READONLY guard straddling, mid-call VirtualProtect
//     rollback, and recursive GetCachedFileUpdateInformation depth cap.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                 0x4000u
#define IDLHID_FILE_UPDATE_INFO     0xBEEF0023u
#define IDLHID_FILESTRUCTW          0xBEEF0004u

#ifndef S_OK
#define S_OK ((HRESULT)0L)
#endif
#ifndef E_NOINTERFACE
#define E_NOINTERFACE ((HRESULT)0x80004002L)
#endif
#ifndef E_POINTER
#define E_POINTER ((HRESULT)0x80004003L)
#endif
#ifndef E_FAIL
#define E_FAIL ((HRESULT)0x80004005L)
#endif
#ifndef E_ACCESSDENIED
#define E_ACCESSDENIED ((HRESULT)0x80070005L)
#endif
#ifndef E_INVALIDARG
#define E_INVALIDARG ((HRESULT)0x80070057L)
#endif

#define HR_ERROR_FILE_NOT_FOUND ((HRESULT)0x80070002L)
#define HR_ERROR_INVALID_DATA   ((HRESULT)0x8007000DL)
#define HR_ERROR_NOT_FOUND      ((HRESULT)0x80070490L)

#define TEST_VT_UI4    19u
#define TEST_VT_LPWSTR 31u

typedef void *TEST_HSTRING;

typedef struct {
    uint16_t vt;
    uint16_t r1;
    uint16_t r2;
    uint16_t r3;
    union {
        uint32_t ulVal;
        const WCHAR *pwszVal;
        uint64_t raw[2];
    } u;
} TEST_PROPVARIANT;

typedef HRESULT (WINAPI *pfn_get_cached_file_update_info)(
    void *psi, TEST_HSTRING *phstrContentId, TEST_HSTRING *phstrAppId);
typedef HRESULT (WINAPI *pfn_ps_create_memory_prop_store)(const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *pfn_sh_create_item_from_idlist)(
    const void *pidl, const GUID *riid, void **ppv);
typedef void *  (WINAPI *pfn_co_task_alloc)(size_t cb);
typedef void    (WINAPI *pfn_co_task_free)(void *pv);
typedef LPCWSTR (WINAPI *pfn_win_get_raw_buf)(TEST_HSTRING h, UINT32 *len);
typedef UINT32  (WINAPI *pfn_win_get_len)(TEST_HSTRING h);
typedef HRESULT (WINAPI *pfn_win_delete_str)(TEST_HSTRING h);

typedef HRESULT (WINAPI *pfn_com_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *pfn_com_release)(void *);
typedef HRESULT (WINAPI *pfn_named_set_value)(void *, LPCWSTR, const TEST_PROPVARIANT *);
typedef HRESULT (WINAPI *pfn_psps_get_storage)(void *, uint8_t **, DWORD *);

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ishell_item = {
    0x43826D1Eu, 0xE718u, 0x42EEu, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
static const GUID k_iid_ipersist_idlist = {
    0x1079ACFCu, 0x29BDu, 0x11D3u, {0x8E, 0x0D, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5}};
static const GUID k_iid_ipersist_folder2 = {
    0x1AC3D9F0u, 0x175Cu, 0x11D1u, {0x95, 0xBE, 0x00, 0x60, 0x97, 0x97, 0xEA, 0x4F}};
static const GUID k_iid_ifolder_view = {
    0xCDE725B0u, 0xCCC9u, 0x4519u, {0x91, 0x7E, 0x32, 0x5D, 0x72, 0xFA, 0xB4, 0xCE}};
static const GUID k_iid_ishell_folder = {
    0x000214E6u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_psps = {
    0xE318AD57u, 0x0AA0u, 0x450Fu, {0xAC, 0xA5, 0x6F, 0xAB, 0x71, 0x03, 0xD9, 0x17}};
static const GUID k_iid_named_store = {
    0x71604B0Fu, 0x97B0u, 0x4764u, {0x85, 0x77, 0x2F, 0x13, 0xE9, 0x8A, 0x14, 0x22}};

static pfn_get_cached_file_update_info g_get_cfu = NULL;
static pfn_ps_create_memory_prop_store g_ps_create = NULL;
static pfn_sh_create_item_from_idlist  g_sh_create_item = NULL;
static pfn_co_task_alloc               g_co_alloc = NULL;
static pfn_co_task_free                g_co_free = NULL;
static pfn_win_get_raw_buf             g_win_raw = NULL;
static pfn_win_get_len                 g_win_len = NULL;
static pfn_win_delete_str              g_win_del = NULL;

static DWORD g_non_exec_data = 0xDEADBEEFu;

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static HRESULT com_qi(void *obj, const GUID *iid, void **out) {
    void **vt = *(void ***)obj;
    return ((pfn_com_qi)vt[0])(obj, iid, out);
}

static ULONG com_release(void *obj) {
    void **vt = *(void ***)obj;
    return ((pfn_com_release)vt[2])(obj);
}

static int check_hstring_eq(TEST_HSTRING h, const WCHAR *expected) {
    UINT32 len = 0xFFFFFFFFu;
    LPCWSTR raw = g_win_raw(h, &len);
    UINT32 exp_len = (UINT32)wcslen(expected);
    if (!raw) return 0;
    if (len != exp_len || g_win_len(h) != exp_len) return 0;
    return memcmp(raw, expected, (size_t)(exp_len + 1u) * sizeof(WCHAR)) == 0;
}

static void put_u16(uint8_t *dst, uint16_t v) {
    dst[0] = (uint8_t)(v & 0xFFu);
    dst[1] = (uint8_t)((v >> 8) & 0xFFu);
}

static void put_u32(uint8_t *dst, uint32_t v) {
    dst[0] = (uint8_t)(v & 0xFFu);
    dst[1] = (uint8_t)((v >> 8) & 0xFFu);
    dst[2] = (uint8_t)((v >> 16) & 0xFFu);
    dst[3] = (uint8_t)((v >> 24) & 0xFFu);
}

typedef struct {
    const WCHAR *name;
    const WCHAR *str_val;
    int          is_u32;
    uint32_t     u32_val;
} prop_entry_t;

// Serializes named properties through real propsys.dll!PSCreateMemoryPropertyStore.
// Caller frees *out_blob via g_co_free.
static int serialize_props(
    const prop_entry_t *entries, size_t count, uint8_t **out_blob, DWORD *out_len)
{
    void *persist = NULL;
    void *named = NULL;
    if (g_ps_create(&k_iid_psps, &persist) != S_OK || !persist) return 0;
    if (com_qi(persist, &k_iid_named_store, &named) != S_OK || !named) {
        com_release(persist);
        return 0;
    }
    void **nvt = *(void ***)named;
    for (size_t i = 0; i < count; i++) {
        TEST_PROPVARIANT pv;
        memset(&pv, 0, sizeof(pv));
        if (entries[i].is_u32) {
            pv.vt = TEST_VT_UI4;
            pv.u.ulVal = entries[i].u32_val;
        } else {
            pv.vt = TEST_VT_LPWSTR;
            pv.u.pwszVal = entries[i].str_val;
        }
        if (((pfn_named_set_value)nvt[4])(named, entries[i].name, &pv) != S_OK) {
            com_release(named);
            com_release(persist);
            return 0;
        }
    }
    com_release(named);

    void **pvt = *(void ***)persist;
    *out_blob = NULL;
    *out_len = 0;
    HRESULT hr = ((pfn_psps_get_storage)pvt[5])(persist, out_blob, out_len);
    com_release(persist);
    return hr == S_OK;
}

typedef struct {
    uint32_t       id;
    const uint8_t *data;
    size_t         len;
} hid_spec_t;

// Builds a real multi-item Windows FS PIDL (MyComputer -> C:\ -> <file_name>)
// with a 0xBEEF0004 FileStructW first hidden ID plus `extra_hids`.
// Returns total byte length (including trailing 0x0000 terminator).
static size_t build_fs_pidl(
    uint8_t *buf, size_t cap,
    const WCHAR *file_name,
    const hid_spec_t *extra_hids, size_t extra_count,
    int il_append_style)
{
    static const uint8_t my_computer[20] = {
        20, 0, 0x1F, 0x50, 0xE0, 0x4F, 0xD0, 0x20, 0xEA, 0x3A,
        0x69, 0x10, 0xA2, 0xD8, 0x08, 0x00, 0x2B, 0x30, 0x30, 0x9D
    };
    size_t pos = 0;
    if (pos + sizeof(my_computer) + 25u + 64u > cap) return 0;

    // Item 1: MyComputer
    memcpy(buf + pos, my_computer, sizeof(my_computer));
    pos += sizeof(my_computer);

    // Item 2: Drive C:\ (25 bytes)
    memset(buf + pos, 0, 25u);
    put_u16(buf + pos, 25u);
    buf[pos + 2u] = 0x2Fu;
    memcpy(buf + pos + 3u, "C:\\", 4u);
    pos += 25u;

    // Item 3: File item (0x32)
    size_t item_start = pos;
    memset(buf + pos, 0, 24u);
    buf[pos + 2u] = 0x32u;
    put_u16(buf + pos + 12u, 0x0020u); // FILE_ATTRIBUTE_ARCHIVE
    memcpy(buf + pos + 14u, "SHORT.TXT", 10u); // 10 bytes (even)
    pos += 24u;

    uint16_t first_off = (uint16_t)(pos - item_start);

    // Hidden ID #1: 0xBEEF0004 (FileStructW)
    size_t name_chars = wcslen(file_name) + 1u;
    size_t fsw_len = 20u + name_chars * 2u + (il_append_style ? 2u : 0u);
    if (pos + fsw_len + 4u > cap) return 0;
    memset(buf + pos, 0, fsw_len);
    put_u16(buf + pos, (uint16_t)fsw_len);
    put_u16(buf + pos + 2u, 0x0003u);
    put_u32(buf + pos + 4u, IDLHID_FILESTRUCTW);
    memcpy(buf + pos + 20u, file_name, name_chars * 2u);
    if (il_append_style) {
        put_u16(buf + pos + fsw_len - 2u, first_off);
    }
    pos += fsw_len;

    for (size_t i = 0; i < extra_count; i++) {
        size_t hid_len = 8u + extra_hids[i].len + (il_append_style ? 2u : 0u);
        if (pos + hid_len + 4u > cap) return 0;
        put_u16(buf + pos, (uint16_t)hid_len);
        put_u16(buf + pos + 2u, 0u);
        put_u32(buf + pos + 4u, extra_hids[i].id);
        if (extra_hids[i].len > 0u) {
            memcpy(buf + pos + 8u, extra_hids[i].data, extra_hids[i].len);
        }
        if (il_append_style) {
            put_u16(buf + pos + hid_len - 2u, first_off);
        }
        pos += hid_len;
    }

    if (!il_append_style) {
        put_u16(buf + pos, first_off);
        pos += 2u;
    }

    put_u16(buf + item_start, (uint16_t)(pos - item_start));
    // PIDL NUL terminator
    put_u16(buf + pos, 0u);
    pos += 2u;
    return pos;
}

// ---------------------------------------------------------------------------
// Custom guest COM objects (IPersistIDList, IPersistFolder2, IFolderView, IUnknown-only)
// ---------------------------------------------------------------------------
typedef struct mock_persist mock_persist_t;
struct mock_persist {
    void          **vtbl;
    ULONG           refs;
    GUID            accept_iid;
    const uint8_t  *pidl_bytes;
    size_t          pidl_len;
    int             return_null;
    HRESULT         get_hr;
    void           *protect_target;
    int             reenter_self;
    int             reenter_depth;
    HRESULT         reenter_last_hr;
    int             tamper_after_qi;
    void          **tampered_vtbl;
};

static void *g_tampered_vtbl[6];

static HRESULT WINAPI mp_qi(void *self, const GUID *riid, void **ppv) {
    mock_persist_t *o = (mock_persist_t *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_POINTER;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &o->accept_iid)) {
        o->refs++;
        *ppv = self;
        if (o->tamper_after_qi) {
            o->vtbl = o->tampered_vtbl;
        }
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI mp_addref(void *self) {
    return ++((mock_persist_t *)self)->refs;
}

static ULONG WINAPI mp_release(void *self) {
    mock_persist_t *o = (mock_persist_t *)self;
    if (o->refs > 0) o->refs--;
    return o->refs;
}

static HRESULT WINAPI mp_stub(void *self) {
    (void)self;
    return E_FAIL;
}

static HRESULT WINAPI mp_get_idlist(void *self, void **ppidl) {
    mock_persist_t *o = (mock_persist_t *)self;
    if (o->protect_target) {
        DWORD old = 0;
        VirtualProtect(o->protect_target, PAGE_STRIDE, PAGE_READONLY, &old);
    }
    if (o->reenter_self) {
        o->reenter_depth++;
        TEST_HSTRING h = NULL;
        HRESULT hr = g_get_cfu(self, &h, NULL);
        o->reenter_last_hr = hr;
        return hr;
    }
    if (o->get_hr < 0) return o->get_hr;
    if (o->return_null) {
        *ppidl = NULL;
        return S_OK;
    }
    uint8_t *copy = (uint8_t *)g_co_alloc(o->pidl_len);
    if (!copy) return E_FAIL;
    memcpy(copy, o->pidl_bytes, o->pidl_len);
    *ppidl = copy;
    return S_OK;
}

static void *g_mp_vtbl[6] = {
    (void *)mp_qi,
    (void *)mp_addref,
    (void *)mp_release,
    (void *)mp_stub,
    (void *)mp_stub,
    (void *)mp_get_idlist
};

typedef struct {
    void           **vtbl;
    ULONG            refs;
    mock_persist_t  *folder;
} mock_folder_view_t;

static HRESULT WINAPI fv_qi(void *self, const GUID *riid, void **ppv) {
    mock_folder_view_t *v = (mock_folder_view_t *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_ifolder_view)) {
        v->refs++;
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI fv_addref(void *self) {
    return ++((mock_folder_view_t *)self)->refs;
}

static ULONG WINAPI fv_release(void *self) {
    mock_folder_view_t *v = (mock_folder_view_t *)self;
    if (v->refs > 0) v->refs--;
    return v->refs;
}

static HRESULT WINAPI fv_get_folder(void *self, const GUID *riid, void **ppv) {
    mock_folder_view_t *v = (mock_folder_view_t *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!guid_eq(riid, &k_iid_ishell_folder)) return E_NOINTERFACE;
    v->folder->refs++;
    *ppv = v->folder;
    return S_OK;
}

static void *g_fv_vtbl[6] = {
    (void *)fv_qi,
    (void *)fv_addref,
    (void *)fv_release,
    (void *)mp_stub,
    (void *)mp_stub,
    (void *)fv_get_folder
};

int main(void) {
    HMODULE hStorage = LoadLibraryA("windows.storage.dll");
    HMODULE hPropsys = LoadLibraryA("propsys.dll");
    HMODULE hShell32 = LoadLibraryA("shell32.dll");
    HMODULE hOle32   = LoadLibraryA("ole32.dll");
    HMODULE hCombase = LoadLibraryA("combase.dll");
    CHECK(hStorage && hPropsys && hShell32 && hOle32 && hCombase);

    // Verify both named and ordinal #938 resolve to the same entry point.
    FARPROC pByName = GetProcAddress(hStorage, "GetCachedFileUpdateInformation");
    FARPROC pByOrd  = GetProcAddress(hStorage, MAKEINTRESOURCEA(938));
    CHECK(pByName != NULL);
    CHECK(pByOrd == pByName);
    g_get_cfu = (pfn_get_cached_file_update_info)(void *)pByName;

    g_ps_create      = (pfn_ps_create_memory_prop_store)(void *)GetProcAddress(hPropsys, "PSCreateMemoryPropertyStore");
    g_sh_create_item = (pfn_sh_create_item_from_idlist)(void *)GetProcAddress(hShell32, "SHCreateItemFromIDList");
    g_co_alloc       = (pfn_co_task_alloc)(void *)GetProcAddress(hOle32, "CoTaskMemAlloc");
    g_co_free        = (pfn_co_task_free)(void *)GetProcAddress(hOle32, "CoTaskMemFree");
    g_win_raw        = (pfn_win_get_raw_buf)(void *)GetProcAddress(hCombase, "WindowsGetStringRawBuffer");
    g_win_len        = (pfn_win_get_len)(void *)GetProcAddress(hCombase, "WindowsGetStringLen");
    g_win_del        = (pfn_win_delete_str)(void *)GetProcAddress(hCombase, "WindowsDeleteString");
    CHECK(g_ps_create && g_sh_create_item && g_co_alloc && g_co_free);
    CHECK(g_win_raw && g_win_len && g_win_del);

    // -----------------------------------------------------------------------
    // 1. Positive: real SHCreateItemFromIDList IShellItem + ILAppendHiddenID
    //    format + decoy hidden IDs before and after 0xBEEF0023 + unaligned outs
    // -----------------------------------------------------------------------
    uint8_t *blob_full = NULL;
    DWORD blob_full_len = 0;
    {
        const prop_entry_t props[2] = {
            { L"ContentId", L"cid-win11-269", 0, 0 },
            { L"AppId",     L"Contoso.FileUpdater!App", 0, 0 },
        };
        CHECK(serialize_props(props, 2u, &blob_full, &blob_full_len));
        CHECK(blob_full != NULL && blob_full_len > 0u);
    }

    static const uint8_t decoy_a[] = "decoy-before";
    static const uint8_t decoy_b[] = "decoy-after";
    uint8_t pidl_full[2048];
    size_t pidl_full_len = 0;
    {
        hid_spec_t hids[3] = {
            { 0xBEEF0019u, decoy_a, sizeof(decoy_a) },
            { IDLHID_FILE_UPDATE_INFO, blob_full, blob_full_len },
            { 0xBEEF0099u, decoy_b, sizeof(decoy_b) },
        };
        pidl_full_len = build_fs_pidl(pidl_full, sizeof(pidl_full), L"report.docx", hids, 3u, 1);
        CHECK(pidl_full_len > 0u);
    }

    void *real_item = NULL;
    CHECK(g_sh_create_item(pidl_full, &k_iid_ishell_item, &real_item) == S_OK);
    CHECK(real_item != NULL);

    {
        uint8_t c_buf[17];
        uint8_t a_buf[17];
        memset(c_buf, 0xAA, sizeof(c_buf));
        memset(a_buf, 0xBB, sizeof(a_buf));
        TEST_HSTRING sentinel = (TEST_HSTRING)(uintptr_t)0xDEADBEEFu;
        memcpy(c_buf + 1, &sentinel, sizeof(sentinel));
        memcpy(a_buf + 3, &sentinel, sizeof(sentinel));

        CHECK(g_get_cfu(real_item, (TEST_HSTRING *)(c_buf + 1), (TEST_HSTRING *)(a_buf + 3)) == S_OK);
        CHECK(c_buf[0] == 0xAAu && c_buf[9] == 0xAAu);
        CHECK(a_buf[2] == 0xBBu && a_buf[11] == 0xBBu);

        TEST_HSTRING h_cid = NULL;
        TEST_HSTRING h_aid = NULL;
        memcpy(&h_cid, c_buf + 1, sizeof(h_cid));
        memcpy(&h_aid, a_buf + 3, sizeof(h_aid));
        CHECK(check_hstring_eq(h_cid, L"cid-win11-269"));
        CHECK(check_hstring_eq(h_aid, L"Contoso.FileUpdater!App"));
        CHECK(g_win_del(h_cid) == S_OK);
        CHECK(g_win_del(h_aid) == S_OK);
    }

    // Both outputs NULL still validates PIDL & serialized property storage.
    CHECK(g_get_cfu(real_item, NULL, NULL) == S_OK);
    com_release(real_item);

    // -----------------------------------------------------------------------
    // 2. Positive: without internal 2-byte trailer + case-insensitive Unicode
    // -----------------------------------------------------------------------
    {
        uint8_t *blob_uni = NULL;
        DWORD blob_uni_len = 0;
        const prop_entry_t props[2] = {
            { L"contentid", L"uni-\x30C6\x30B9\x30C8-7", 0, 0 },
            { L"appid",     L"App.\x00DC" L"nicode!Main", 0, 0 },
        };
        CHECK(serialize_props(props, 2u, &blob_uni, &blob_uni_len));

        uint8_t pidl_nt[2048];
        hid_spec_t hid = { IDLHID_FILE_UPDATE_INFO, blob_uni, blob_uni_len };
        size_t len = build_fs_pidl(pidl_nt, sizeof(pidl_nt), L"uni.txt", &hid, 1u, 0);
        CHECK(len > 0u);
        g_co_free(blob_uni);

        void *item_uni = NULL;
        CHECK(g_sh_create_item(pidl_nt, &k_iid_ishell_item, &item_uni) == S_OK);
        TEST_HSTRING h_cid = NULL, h_aid = NULL;
        CHECK(g_get_cfu(item_uni, &h_cid, &h_aid) == S_OK);
        CHECK(check_hstring_eq(h_cid, L"uni-\x30C6\x30B9\x30C8-7"));
        CHECK(check_hstring_eq(h_aid, L"App.\x00DC" L"nicode!Main"));
        CHECK(g_win_del(h_cid) == S_OK);
        CHECK(g_win_del(h_aid) == S_OK);
        com_release(item_uni);
    }

    // -----------------------------------------------------------------------
    // 3. Partial fields, missing/wrong-type/empty values, atomic cleanup
    // -----------------------------------------------------------------------
    {
        uint8_t *blob_cid_only = NULL;
        DWORD len_cid_only = 0;
        const prop_entry_t props[1] = { { L"ContentId", L"only-cid", 0, 0 } };
        CHECK(serialize_props(props, 1u, &blob_cid_only, &len_cid_only));

        uint8_t pidl[2048];
        hid_spec_t hid = { IDLHID_FILE_UPDATE_INFO, blob_cid_only, len_cid_only };
        CHECK(build_fs_pidl(pidl, sizeof(pidl), L"cidonly.bin", &hid, 1u, 1) > 0u);
        g_co_free(blob_cid_only);

        void *item = NULL;
        CHECK(g_sh_create_item(pidl, &k_iid_ishell_item, &item) == S_OK);

        // Requesting only ContentId succeeds.
        TEST_HSTRING h_cid = NULL;
        CHECK(g_get_cfu(item, &h_cid, NULL) == S_OK);
        CHECK(check_hstring_eq(h_cid, L"only-cid"));
        CHECK(g_win_del(h_cid) == S_OK);

        // Requesting both fails E_FAIL and leaves both out-slots NULL (atomic rollback).
        h_cid = (TEST_HSTRING)(uintptr_t)0x1234u;
        TEST_HSTRING h_aid = (TEST_HSTRING)(uintptr_t)0x5678u;
        CHECK(g_get_cfu(item, &h_cid, &h_aid) == E_FAIL);
        CHECK(h_cid == NULL && h_aid == NULL);
        com_release(item);
    }

    {
        // Empty AppId -> E_INVALIDARG with atomic cleanup of ContentId.
        uint8_t *blob_empty = NULL;
        DWORD len_empty = 0;
        const prop_entry_t props[2] = {
            { L"ContentId", L"good-cid", 0, 0 },
            { L"AppId",     L"",         0, 0 },
        };
        CHECK(serialize_props(props, 2u, &blob_empty, &len_empty));

        uint8_t pidl[2048];
        hid_spec_t hid = { IDLHID_FILE_UPDATE_INFO, blob_empty, len_empty };
        CHECK(build_fs_pidl(pidl, sizeof(pidl), L"emptyapp.bin", &hid, 1u, 1) > 0u);
        g_co_free(blob_empty);

        void *item = NULL;
        CHECK(g_sh_create_item(pidl, &k_iid_ishell_item, &item) == S_OK);
        TEST_HSTRING h_cid = (TEST_HSTRING)(uintptr_t)0x1111u;
        TEST_HSTRING h_aid = (TEST_HSTRING)(uintptr_t)0x2222u;
        CHECK(g_get_cfu(item, &h_cid, &h_aid) == E_INVALIDARG);
        CHECK(h_cid == NULL && h_aid == NULL);
        com_release(item);
    }

    {
        // Wrong PROPVARIANT type (VT_UI4) -> E_FAIL.
        uint8_t *blob_u32 = NULL;
        DWORD len_u32 = 0;
        const prop_entry_t props[1] = { { L"ContentId", NULL, 1, 99u } };
        CHECK(serialize_props(props, 1u, &blob_u32, &len_u32));

        uint8_t pidl[2048];
        hid_spec_t hid = { IDLHID_FILE_UPDATE_INFO, blob_u32, len_u32 };
        CHECK(build_fs_pidl(pidl, sizeof(pidl), L"wrongtype.bin", &hid, 1u, 1) > 0u);
        g_co_free(blob_u32);

        void *item = NULL;
        CHECK(g_sh_create_item(pidl, &k_iid_ishell_item, &item) == S_OK);
        TEST_HSTRING h_cid = (TEST_HSTRING)(uintptr_t)0x3333u;
        CHECK(g_get_cfu(item, &h_cid, NULL) == E_FAIL);
        CHECK(h_cid == NULL);
        com_release(item);
    }

    // -----------------------------------------------------------------------
    // 4. Negative PIDLs: plain, corrupt [MS-PROPSTORE], trailing garbage,
    //    bad hidden-ID signature, empty PIDL, parent-only 0xBEEF0023
    // -----------------------------------------------------------------------
    {
        uint8_t pidl_plain[1024];
        CHECK(build_fs_pidl(pidl_plain, sizeof(pidl_plain), L"plain.txt", NULL, 0u, 1) > 0u);
        void *item = NULL;
        CHECK(g_sh_create_item(pidl_plain, &k_iid_ishell_item, &item) == S_OK);
        TEST_HSTRING h_cid = (TEST_HSTRING)(uintptr_t)0x4444u;
        CHECK(g_get_cfu(item, &h_cid, NULL) == HR_ERROR_NOT_FOUND);
        CHECK(h_cid == NULL);
        com_release(item);
    }

    {
        static const uint8_t corrupt_bytes[] = { 0x20, 0x00, 0x00, 0x00, 'B', 'A', 'D', '!' };
        uint8_t pidl[1024];
        hid_spec_t hid = { IDLHID_FILE_UPDATE_INFO, corrupt_bytes, sizeof(corrupt_bytes) };
        CHECK(build_fs_pidl(pidl, sizeof(pidl), L"corrupt.bin", &hid, 1u, 1) > 0u);
        void *item = NULL;
        CHECK(g_sh_create_item(pidl, &k_iid_ishell_item, &item) == S_OK);
        TEST_HSTRING h_cid = NULL;
        CHECK(g_get_cfu(item, &h_cid, NULL) == HR_ERROR_INVALID_DATA);
        CHECK(h_cid == NULL);
        com_release(item);
    }

    {
        // Valid [MS-PROPSTORE] followed by non-footer garbage 0xDEAD -> ERROR_INVALID_DATA.
        uint8_t garbage_buf[1024];
        CHECK(blob_full_len + 2u <= sizeof(garbage_buf));
        memcpy(garbage_buf, blob_full, blob_full_len);
        garbage_buf[blob_full_len]     = 0xADu;
        garbage_buf[blob_full_len + 1] = 0xDEu;

        uint8_t pidl[2048];
        hid_spec_t hid = { IDLHID_FILE_UPDATE_INFO, garbage_buf, blob_full_len + 2u };
        CHECK(build_fs_pidl(pidl, sizeof(pidl), L"garbage.bin", &hid, 1u, 0) > 0u);
        void *item = NULL;
        CHECK(g_sh_create_item(pidl, &k_iid_ishell_item, &item) == S_OK);
        TEST_HSTRING h_cid = NULL;
        CHECK(g_get_cfu(item, &h_cid, NULL) == HR_ERROR_INVALID_DATA);
        com_release(item);
    }

    // -----------------------------------------------------------------------
    // 5. Custom guest COM objects: IPersistIDList, IPersistFolder2,
    //    IFolderView -> IShellFolder, IUnknown-only
    // -----------------------------------------------------------------------
    {
        mock_persist_t pf2;
        memset(&pf2, 0, sizeof(pf2));
        pf2.vtbl = g_mp_vtbl;
        pf2.refs = 1;
        pf2.accept_iid = k_iid_ipersist_folder2;
        pf2.pidl_bytes = pidl_full;
        pf2.pidl_len   = pidl_full_len;

        TEST_HSTRING h_cid = NULL, h_aid = NULL;
        CHECK(g_get_cfu(&pf2, &h_cid, &h_aid) == S_OK);
        CHECK(check_hstring_eq(h_cid, L"cid-win11-269"));
        CHECK(check_hstring_eq(h_aid, L"Contoso.FileUpdater!App"));
        CHECK(g_win_del(h_cid) == S_OK);
        CHECK(g_win_del(h_aid) == S_OK);
        CHECK(pf2.refs == 1u);

        // IPersistFolder2 returning S_OK + NULL -> ERROR_FILE_NOT_FOUND (0x80070002)
        pf2.return_null = 1;
        CHECK(g_get_cfu(&pf2, &h_cid, NULL) == HR_ERROR_FILE_NOT_FOUND);
        CHECK(pf2.refs == 1u);
        pf2.return_null = 0;

        // IPersistIDList returning S_OK + NULL -> ERROR_NOT_FOUND (0x80070490)
        pf2.accept_iid = k_iid_ipersist_idlist;
        pf2.return_null = 1;
        CHECK(g_get_cfu(&pf2, &h_cid, NULL) == HR_ERROR_NOT_FOUND);
        CHECK(pf2.refs == 1u);
        pf2.return_null = 0;

        // Empty PIDL (cb == 0) -> ERROR_NOT_FOUND
        uint8_t empty_pidl[2] = { 0, 0 };
        pf2.pidl_bytes = empty_pidl;
        pf2.pidl_len   = sizeof(empty_pidl);
        CHECK(g_get_cfu(&pf2, &h_cid, NULL) == HR_ERROR_NOT_FOUND);
        CHECK(pf2.refs == 1u);

        // Parent-only 0xBEEF0023 (followed by plain leaf SHITEMID) -> ERROR_NOT_FOUND
        uint8_t parent_only[2100];
        CHECK(pidl_full_len >= 2u && pidl_full_len + 26u <= sizeof(parent_only));
        memcpy(parent_only, pidl_full, pidl_full_len - 2u);
        size_t p = pidl_full_len - 2u;
        memset(parent_only + p, 0, 24u);
        put_u16(parent_only + p, 24u);
        parent_only[p + 2u] = 0x32u;
        memcpy(parent_only + p + 14u, "LEAF.TXT", 9u);
        p += 24u;
        put_u16(parent_only + p, 0u);
        p += 2u;
        pf2.pidl_bytes = parent_only;
        pf2.pidl_len   = p;
        CHECK(g_get_cfu(&pf2, &h_cid, NULL) == HR_ERROR_NOT_FOUND);
        CHECK(pf2.refs == 1u);

        // Error propagation from GetIDList
        pf2.get_hr = E_ACCESSDENIED;
        CHECK(g_get_cfu(&pf2, &h_cid, NULL) == E_ACCESSDENIED);
        CHECK(pf2.refs == 1u);
        pf2.get_hr = S_OK;

        // IFolderView -> GetFolder(IID_IShellFolder) -> IPersistIDList
        pf2.pidl_bytes = pidl_full;
        pf2.pidl_len   = pidl_full_len;
        mock_folder_view_t fv = { g_fv_vtbl, 1u, &pf2 };
        CHECK(g_get_cfu(&fv, &h_cid, &h_aid) == S_OK);
        CHECK(check_hstring_eq(h_cid, L"cid-win11-269"));
        CHECK(check_hstring_eq(h_aid, L"Contoso.FileUpdater!App"));
        CHECK(g_win_del(h_cid) == S_OK);
        CHECK(g_win_del(h_aid) == S_OK);
        CHECK(fv.refs == 1u && pf2.refs == 1u);

        // IUnknown-only object -> E_NOINTERFACE
        mock_persist_t unk_only = pf2;
        unk_only.accept_iid = k_iid_iunknown;
        unk_only.refs = 1u;
        CHECK(g_get_cfu(&unk_only, &h_cid, NULL) == E_NOINTERFACE);
        CHECK(unk_only.refs == 1u);

        // -------------------------------------------------------------------
        // 6. Adversarial: NULL/invalid psi, aliasing, guard pages, mid-call
        //    VirtualProtect rollback, vtable tampering, recursion cap
        // -------------------------------------------------------------------
        h_cid = (TEST_HSTRING)(uintptr_t)0x5555u;
        h_aid = (TEST_HSTRING)(uintptr_t)0x6666u;
        CHECK(g_get_cfu(NULL, &h_cid, &h_aid) == E_NOINTERFACE);
        CHECK(h_cid == NULL && h_aid == NULL);

        // Overlapping content_id & app_id (exact and partial +4) -> E_INVALIDARG
        uint8_t alias_buf[16];
        memset(alias_buf, 0xFF, sizeof(alias_buf));
        CHECK(g_get_cfu(&pf2, (TEST_HSTRING *)alias_buf, (TEST_HSTRING *)alias_buf) == E_INVALIDARG);
        memset(alias_buf, 0xFF, sizeof(alias_buf));
        CHECK(g_get_cfu(&pf2, (TEST_HSTRING *)alias_buf, (TEST_HSTRING *)(alias_buf + 4)) == E_INVALIDARG);

        // Output overlapping psi COM header -> E_POINTER without clobbering vtable
        void **saved_vtbl = pf2.vtbl;
        CHECK(g_get_cfu(&pf2, (TEST_HSTRING *)(void *)&pf2, NULL) == E_POINTER);
        CHECK(pf2.vtbl == saved_vtbl);

        // Non-exec vtable on psi -> E_POINTER
        void *bad_vtbl_slots[6] = {
            &g_non_exec_data, &g_non_exec_data, &g_non_exec_data,
            &g_non_exec_data, &g_non_exec_data, &g_non_exec_data
        };
        mock_persist_t bad_obj = pf2;
        bad_obj.vtbl = bad_vtbl_slots;
        CHECK(g_get_cfu(&bad_obj, &h_cid, NULL) == E_POINTER);

        // Mid-call vtable tampering after QueryInterface -> E_POINTER
        memcpy(g_tampered_vtbl, g_mp_vtbl, sizeof(g_tampered_vtbl));
        g_tampered_vtbl[5] = &g_non_exec_data;
        mock_persist_t tamper_obj = pf2;
        tamper_obj.refs = 1u;
        tamper_obj.tamper_after_qi = 1;
        tamper_obj.tampered_vtbl = g_tampered_vtbl;
        CHECK(g_get_cfu(&tamper_obj, &h_cid, NULL) == E_POINTER);
        CHECK(tamper_obj.refs == 1u);

        // Guard page straddling & mid-call VirtualProtect rollback
        uint8_t *region = (uint8_t *)VirtualAlloc(
            NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(region != NULL);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(region + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != 0);

        // Unmapped / PAGE_NOACCESS psi -> E_POINTER
        CHECK(g_get_cfu(region + PAGE_STRIDE, &h_cid, NULL) == E_POINTER);
        // Straddling out-pointer -> E_POINTER
        CHECK(g_get_cfu(&pf2, (TEST_HSTRING *)(region + PAGE_STRIDE - 4u), NULL) == E_POINTER);
        // Mid-call VirtualProtect(PAGE_READONLY) on out-pointer during GetIDList -> E_POINTER
        pf2.protect_target = region;
        CHECK(g_get_cfu(&pf2, (TEST_HSTRING *)region, NULL) == E_POINTER);
        CHECK(pf2.refs == 1u);
        pf2.protect_target = NULL;
        CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READWRITE, &old_prot) != 0);
        CHECK(VirtualFree(region, 0, MEM_RELEASE) != 0);

        // Recursive reentrancy depth cap -> E_FAIL at depth 16
        pf2.reenter_self = 1;
        pf2.reenter_depth = 0;
        pf2.reenter_last_hr = S_OK;
        CHECK(g_get_cfu(&pf2, &h_cid, NULL) == E_FAIL);
        CHECK(pf2.reenter_depth == 16);
        CHECK(pf2.reenter_last_hr == E_FAIL);
        CHECK(pf2.refs == 1u);
        pf2.reenter_self = 0;
    }

    g_co_free(blob_full);
    puts("PASS zero_cache269");
    return 0;
}
