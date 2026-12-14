// Dynamic Win64 guest checks for verified retail x64 propsys.dll ordinal-only exports:
//   #402 InitPropVariantFromDateVector                  (RVA 0x8fbf0 -> 0x8d268)
//   #403 Keyword/hierarchy '/'-path canonicalizer       (RVA 0x99b30)
//   #404 PropVariantToSystemTime                        (RVA 0x906b0)
//   #405 PSApplyPropertyChangeArray                     (RVA 0x81f10)
//   #406 PSApplyPropertyChange                          (RVA 0x62bd0)
//   #407 PSCreateMemoryPropertyStoreFromSerializedStorage (RVA 0x28c70)
//   #408 PSCreatePropertyKeyStore                       (RVA 0x2fdb0)
//   #411 InitPropVariantFromStream                      (RVA 0x8fc80)
//   #412 PropVariantToStreamObjectAsBlob                (RVA 0x90420)
//   #413 PSCreateAdapterFromObject                      (RVA 0x7b6f0)
//   #414 PSCreateAdapterFromObjectArray                 (RVA 0x81780)
//   #418 PSGetKindForExtension                          (RVA 0x31650)
//   #420 SHFormatDateTimeW                              (RVA 0x10a60)
//   #421 StrFormatByteSizeW                             (RVA 0x10630)
//   #422 StrFormatKBSizeW                               (RVA 0x11fd0)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define HR_ERROR_NO_DATA          ((HRESULT)0x800700E8u)
#define HR_INSUFFICIENT_BUFFER    ((HRESULT)0x8007007Au)
#define HR_ELEMENTNOTFOUND        ((HRESULT)0x8002802Bu)
#define HR_STG_ACCESSDENIED       ((HRESULT)0x80030005u)

#define RAW_VT_EMPTY    0u
#define RAW_VT_DATE     7u
#define RAW_VT_UI4      19u
#define RAW_VT_LPWSTR   31u
#define RAW_VT_FILETIME 64u
#define RAW_VT_BLOB     65u
#define RAW_VT_VECTOR   0x1000u

typedef struct {
    void *const *vt;
} ComIface;

typedef struct {
    uint16_t vt;
    uint16_t r1;
    uint16_t r2;
    uint16_t r3;
    union {
        uint32_t ulVal;
        double date;
        FILETIME filetime;
        LPWSTR pwszVal;
        struct {
            uint32_t count;
            uint32_t pad;
            void *ptr;
        } vec;
    } u;
} RawPropVariant;

typedef struct {
    GUID fmtid;
    DWORD pid;
} RawPropertyKey;

typedef struct {
    LPWSTR pwcsName;
    DWORD type;
    ULARGE_INTEGER cbSize;
    FILETIME mtime;
    FILETIME ctime;
    FILETIME atime;
    DWORD grfMode;
    DWORD grfLocksSupported;
    GUID clsid;
    DWORD grfStateBits;
    DWORD reserved;
} RawStatStg;

_Static_assert(sizeof(GUID) == 16, "Win64 GUID size");
_Static_assert(sizeof(RawPropVariant) == 24, "Win64 PROPVARIANT size");
_Static_assert(offsetof(RawPropVariant, u.vec.count) == 8, "PROPVARIANT vector count offset");
_Static_assert(offsetof(RawPropVariant, u.vec.ptr) == 16, "PROPVARIANT vector ptr offset");
_Static_assert(sizeof(RawPropertyKey) == 20, "Win64 PROPERTYKEY size");
_Static_assert(sizeof(RawStatStg) == 80, "Win64 STATSTG size");
_Static_assert(offsetof(RawStatStg, cbSize) == 16, "STATSTG.cbSize offset");
_Static_assert(sizeof(SYSTEMTIME) == 16, "Win64 SYSTEMTIME size");

// Retail ordinal-only propsys.dll signatures
typedef HRESULT (WINAPI *ord402_fn)(const double *, ULONG, RawPropVariant *);
typedef HRESULT (WINAPI *ord403_fn)(LPCWSTR, LPWSTR *, UINT *);
typedef HRESULT (WINAPI *ord404_fn)(const RawPropVariant *, int, SYSTEMTIME *);
typedef HRESULT (WINAPI *ord405_fn)(void *, void *);
typedef HRESULT (WINAPI *ord406_fn)(void *, void *, RawPropVariant *, RawPropVariant *);
typedef HRESULT (WINAPI *ord407_fn)(const BYTE *, DWORD, DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *ord408_fn)(const RawPropertyKey *, UINT, const GUID *, void **);
typedef HRESULT (WINAPI *ord411_fn)(void *, RawPropVariant *);
typedef HRESULT (WINAPI *ord412_fn)(const RawPropVariant *, const GUID *, void **);
typedef HRESULT (WINAPI *ord413_fn)(void *, DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *ord414_fn)(void *const *, DWORD, DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *ord418_fn)(LPCWSTR, LPWSTR *);
typedef int     (WINAPI *ord420_fn)(const FILETIME *, DWORD *, LPWSTR, UINT);
typedef LPWSTR  (WINAPI *ord421_fn)(LONGLONG, LPWSTR, UINT);
typedef LPWSTR  (WINAPI *ord422_fn)(LONGLONG, LPWSTR, UINT);

// Existing documented helper exports
typedef HRESULT (WINAPI *co_init_ex_fn)(LPVOID, DWORD);
typedef void    (WINAPI *co_uninit_fn)(void);
typedef void    (WINAPI *cotask_free_fn)(LPVOID);
typedef HRESULT (WINAPI *pv_clear_fn)(RawPropVariant *);
typedef HRESULT (WINAPI *ps_create_mem_store_fn)(const GUID *, void **);
typedef HRESULT (WINAPI *ps_create_simple_change_fn)(int, const RawPropertyKey *, const RawPropVariant *, const GUID *, void **);
typedef HRESULT (WINAPI *ps_create_change_array_fn)(const RawPropertyKey *, const int *, const RawPropVariant *, UINT, const GUID *, void **);
typedef HRESULT (WINAPI *init_pv_str_fn)(LPCWSTR, RawPropVariant *);
typedef HRESULT (WINAPI *init_pv_u32_fn)(ULONG, RawPropVariant *);
typedef HRESULT (WINAPI *pv_change_type_fn)(RawPropVariant *, const RawPropVariant *, int, uint16_t);
typedef HRESULT (WINAPI *pv_to_u32_fn)(const RawPropVariant *, ULONG *);
typedef void   *(WINAPI *sh_create_mem_stream_fn)(const BYTE *, UINT);

typedef LONG (WINAPI *reg_create_w_fn)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, const SECURITY_ATTRIBUTES *, PHKEY, LPDWORD);
typedef LONG (WINAPI *reg_set_w_fn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *reg_del_val_w_fn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *reg_close_fn)(HKEY);

// COM vtable method types
typedef HRESULT (WINAPI *qi_fn)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *release_fn)(void *);
typedef HRESULT (WINAPI *ps_get_val_fn)(void *, const RawPropertyKey *, RawPropVariant *);
typedef HRESULT (WINAPI *ps_set_val_fn)(void *, const RawPropertyKey *, const RawPropVariant *);
typedef HRESULT (WINAPI *persist_get_stg_fn)(void *, BYTE **, DWORD *);
typedef HRESULT (WINAPI *pks_get_count_fn)(void *, int *);
typedef HRESULT (WINAPI *pks_get_at_fn)(void *, int, RawPropertyKey *);
typedef HRESULT (WINAPI *pks_key_fn)(void *, const RawPropertyKey *);
typedef HRESULT (WINAPI *pks_del_at_fn)(void *, int);
typedef HRESULT (WINAPI *stm_read_fn)(void *, void *, ULONG, ULONG *);

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name)

#define SLOT(type, var, ord, hidden) \
    type var = (type)(void *)GetProcAddress(propsys, MAKEINTRESOURCEA(ord)); \
    CHECK(var && !GetProcAddress(propsys, "#" #ord) && !GetProcAddress(propsys, hidden))

static const GUID kIidUnknown =
    { 0x00000000, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidMarshal =
    { 0x00000003, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidStream =
    { 0x0000000C, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidPropSetStorage =
    { 0x0000013A, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidPropStore =
    { 0x886D8EEB, 0x8CF2, 0x4446, { 0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99 } };
static const GUID kIidPersistSerialized =
    { 0xE318AD57, 0x0AA0, 0x450F, { 0xAC, 0xA5, 0x6F, 0xAB, 0x71, 0x03, 0xD9, 0x17 } };
static const GUID kIidPropChange =
    { 0xF917BC8A, 0x1BBA, 0x4478, { 0xA2, 0x45, 0x1B, 0xDE, 0x03, 0xEB, 0x94, 0x31 } };
static const GUID kIidPropChangeArray =
    { 0x380F5CAD, 0x1B5E, 0x42F2, { 0x80, 0x5D, 0x63, 0x7F, 0xD3, 0x92, 0xD3, 0x1E } };
static const GUID kIidPropKeyStore =
    { 0x75BD59AA, 0xF23B, 0x4963, { 0xAB, 0xA4, 0x0B, 0x35, 0x57, 0x52, 0xA9, 0x1B } };
static const GUID kIidBogus =
    { 0x11223344, 0x5566, 0x7788, { 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x02 } };
static const GUID kFmtidStorage =
    { 0xB725F130, 0x47EF, 0x101A, { 0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC } };

static HRESULT com_qi(void *obj, const GUID *iid, void **out) {
    ComIface *ci = (ComIface *)obj;
    return ((qi_fn)ci->vt[0])(obj, iid, out);
}

static ULONG com_release(void *obj) {
    ComIface *ci = (ComIface *)obj;
    return ((release_fn)ci->vt[2])(obj);
}

// ---- Guest COM IStream mock for #411 (proves Win64 guest vtable callback dispatch) ----

typedef struct {
    void *const *vt;
    LONG refs;
    const BYTE *data;
    ULONG len;
    ULONG pos;
    BOOL short_read;
} GuestStream;

static HRESULT WINAPI gs_qi(void *self, const GUID *iid, void **out) {
    GuestStream *s = (GuestStream *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (memcmp(iid, &kIidUnknown, sizeof(GUID)) == 0 ||
        memcmp(iid, &kIidStream, sizeof(GUID)) == 0) {
        s->refs++;
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gs_addref(void *self) {
    return (ULONG)(++((GuestStream *)self)->refs);
}

static ULONG WINAPI gs_release(void *self) {
    return (ULONG)(--((GuestStream *)self)->refs);
}

static HRESULT WINAPI gs_read(void *self, void *pv, ULONG cb, ULONG *pcbRead) {
    GuestStream *s = (GuestStream *)self;
    ULONG avail = (s->pos < s->len) ? (s->len - s->pos) : 0;
    ULONG take = (cb < avail) ? cb : avail;
    if (s->short_read && take > 1) {
        take -= 1;
    }
    if (take > 0) {
        memcpy(pv, s->data + s->pos, take);
        s->pos += take;
    }
    if (pcbRead) *pcbRead = take;
    return (take == cb) ? S_OK : S_FALSE;
}

static HRESULT WINAPI gs_stub(void *self) {
    (void)self;
    return E_NOTIMPL;
}

static HRESULT WINAPI gs_stat(void *self, RawStatStg *pstat, DWORD flags) {
    GuestStream *s = (GuestStream *)self;
    (void)flags;
    if (!pstat) return E_POINTER;
    memset(pstat, 0, sizeof(*pstat));
    pstat->type = 2; // STGTY_STREAM
    pstat->cbSize.QuadPart = s->len;
    return S_OK;
}

static void *const g_guest_stream_vtbl[14] = {
    (void *)gs_qi,      // 0 QueryInterface
    (void *)gs_addref,  // 1 AddRef
    (void *)gs_release, // 2 Release
    (void *)gs_read,    // 3 Read
    (void *)gs_stub,    // 4 Write
    (void *)gs_stub,    // 5 Seek
    (void *)gs_stub,    // 6 SetSize
    (void *)gs_stub,    // 7 CopyTo
    (void *)gs_stub,    // 8 Commit
    (void *)gs_stub,    // 9 Revert
    (void *)gs_stub,    // 10 LockRegion
    (void *)gs_stub,    // 11 UnlockRegion
    (void *)gs_stat,    // 12 Stat
    (void *)gs_stub,    // 13 Clone
};

int main(void) {
    HMODULE propsys = LoadLibraryA("propsys.dll");
    HMODULE ole32 = LoadLibraryA("ole32.dll");
    HMODULE shlwapi = LoadLibraryA("shlwapi.dll");
    HMODULE advapi = LoadLibraryA("advapi32.dll");
    CHECK(propsys && ole32 && shlwapi && advapi);

    BIND(ole32, CoInitializeEx, co_init_ex_fn);
    BIND(ole32, CoUninitialize, co_uninit_fn);
    BIND(ole32, CoTaskMemFree, cotask_free_fn);
    BIND(ole32, PropVariantClear, pv_clear_fn);
    BIND(shlwapi, SHCreateMemStream, sh_create_mem_stream_fn);
    BIND(advapi, RegCreateKeyExW, reg_create_w_fn);
    BIND(advapi, RegSetValueExW, reg_set_w_fn);
    BIND(advapi, RegDeleteValueW, reg_del_val_w_fn);
    BIND(advapi, RegCloseKey, reg_close_fn);

    BIND(propsys, PSCreateMemoryPropertyStore, ps_create_mem_store_fn);
    BIND(propsys, PSCreateSimplePropertyChange, ps_create_simple_change_fn);
    BIND(propsys, PSCreatePropertyChangeArray, ps_create_change_array_fn);
    BIND(propsys, InitPropVariantFromString, init_pv_str_fn);
    BIND(propsys, InitPropVariantFromUInt32, init_pv_u32_fn);
    BIND(propsys, PropVariantChangeType, pv_change_type_fn);
    BIND(propsys, PropVariantToUInt32, pv_to_u32_fn);

    // Verify all 15 retail exports resolve strictly by ordinal (not by "#N" or name).
    SLOT(ord402_fn, p402, 402, "InitPropVariantFromDateVector");
    SLOT(ord403_fn, p403, 403, "PropsysOrdinal403");
    SLOT(ord404_fn, p404, 404, "PropVariantToSystemTime");
    SLOT(ord405_fn, p405, 405, "PSApplyPropertyChangeArray");
    SLOT(ord406_fn, p406, 406, "PSApplyPropertyChange");
    SLOT(ord407_fn, p407, 407, "PSCreateMemoryPropertyStoreFromSerializedStorage");
    SLOT(ord408_fn, p408, 408, "PSCreatePropertyKeyStore");
    SLOT(ord411_fn, p411, 411, "InitPropVariantFromStream");
    SLOT(ord412_fn, p412, 412, "PropVariantToStreamObjectAsBlob");
    SLOT(ord413_fn, p413, 413, "PSCreateAdapterFromObject");
    SLOT(ord414_fn, p414, 414, "PSCreateAdapterFromObjectArray");
    SLOT(ord418_fn, p418, 418, "PSGetKindForExtension");
    SLOT(ord420_fn, p420, 420, "SHFormatDateTimeW");
    SLOT(ord421_fn, p421, 421, "StrFormatByteSizeW");
    SLOT(ord422_fn, p422, 422, "StrFormatKBSizeW");

    CHECK(SUCCEEDED(p_CoInitializeEx(NULL, 2)));

    // ---- 1. #402 InitPropVariantFromDateVector ----
    {
        BYTE raw_src[1 + 16];
        BYTE raw_pv[1 + 24];
        double d0 = 45000.5;
        double d1 = 45001.25;
        memcpy(raw_src + 1, &d0, 8);
        memcpy(raw_src + 9, &d1, 8);
        RawPropVariant *pv = (RawPropVariant *)(raw_pv + 1);
        CHECK(p402((const double *)(raw_src + 1), 2, pv) == S_OK);
        RawPropVariant copy_pv;
        memcpy(&copy_pv, pv, sizeof(copy_pv));
        CHECK(copy_pv.vt == (RAW_VT_VECTOR | RAW_VT_DATE));
        CHECK(copy_pv.u.vec.count == 2 && copy_pv.u.vec.ptr != NULL);
        double g0 = 0.0, g1 = 0.0;
        memcpy(&g0, (const BYTE *)copy_pv.u.vec.ptr, 8);
        memcpy(&g1, (const BYTE *)copy_pv.u.vec.ptr + 8, 8);
        CHECK(g0 == d0 && g1 == d1);
        CHECK(p_PropVariantClear(pv) == S_OK);

        // NULL source zero-initializes elements; 0 count succeeds; bad pointers fail.
        RawPropVariant pv_zero;
        CHECK(p402(NULL, 3, &pv_zero) == S_OK);
        CHECK(pv_zero.vt == (RAW_VT_VECTOR | RAW_VT_DATE) && pv_zero.u.vec.count == 3);
        double z = 1.0;
        memcpy(&z, (const BYTE *)pv_zero.u.vec.ptr + 16, 8);
        CHECK(z == 0.0);
        CHECK(p_PropVariantClear(&pv_zero) == S_OK);

        CHECK(p402(NULL, 0, &pv_zero) == S_OK);
        CHECK(pv_zero.u.vec.count == 0);
        CHECK(p_PropVariantClear(&pv_zero) == S_OK);

        CHECK(p402(NULL, 1, NULL) == E_POINTER);
        CHECK(p402((const double *)(uintptr_t)1, 1, &pv_zero) == E_POINTER);
    }

    // ---- 2. #403 '/'-delimited keyword path canonicalizer ----
    {
        LPWSTR out = NULL;
        UINT parts = 99;
        CHECK(p403(L"  /  Alpha  / /  Beta Gamma \t /  ", &out, &parts) == S_OK);
        CHECK(out != NULL && parts == 2 && wcscmp(out, L"Alpha/Beta Gamma") == 0);
        p_CoTaskMemFree(out);

        out = NULL;
        parts = 5;
        CHECK(p403(NULL, &out, &parts) == S_OK);
        CHECK(out != NULL && parts == 0 && wcscmp(out, L"") == 0);
        p_CoTaskMemFree(out);

        out = NULL;
        CHECK(p403(L"One/Two/Three", &out, NULL) == S_OK);
        CHECK(out != NULL && wcscmp(out, L"One/Two/Three") == 0);
        p_CoTaskMemFree(out);

        CHECK(p403(L"A/B", NULL, NULL) == E_POINTER);
        CHECK(p403((LPCWSTR)(uintptr_t)1, &out, &parts) == E_POINTER);
        CHECK(out == NULL);
    }

    // ---- 3. #404 PropVariantToSystemTime ----
    {
        RawPropVariant pv_str, pv_ft, pv_date, pv_u32;
        memset(&pv_str, 0, sizeof(pv_str));
        memset(&pv_ft, 0, sizeof(pv_ft));
        memset(&pv_date, 0, sizeof(pv_date));
        memset(&pv_u32, 0, sizeof(pv_u32));

        CHECK(p_InitPropVariantFromString(L"2024/02/29:12:34:56.000", &pv_str) == S_OK);
        BYTE st_raw[1 + sizeof(SYSTEMTIME)];
        SYSTEMTIME *st_unaligned = (SYSTEMTIME *)(st_raw + 1);
        CHECK(p404(&pv_str, 0, st_unaligned) == S_OK);
        SYSTEMTIME st;
        memcpy(&st, st_unaligned, sizeof(st));
        CHECK(st.wYear == 2024 && st.wMonth == 2 && st.wDay == 29);
        CHECK(st.wHour == 12 && st.wMinute == 34 && st.wSecond == 56);

        CHECK(p_PropVariantChangeType(&pv_ft, &pv_str, 0, RAW_VT_FILETIME) == S_OK);
        memset(&st, 0, sizeof(st));
        CHECK(p404(&pv_ft, 0, &st) == S_OK);
        CHECK(st.wYear == 2024 && st.wMonth == 2 && st.wDay == 29);

        CHECK(p_PropVariantChangeType(&pv_date, &pv_ft, 0, RAW_VT_DATE) == S_OK);
        memset(&st, 0, sizeof(st));
        CHECK(p404(&pv_date, 0, &st) == S_OK);
        CHECK(st.wYear == 2024 && st.wMonth == 2 && st.wDay == 29);

        SYSTEMTIME st_local;
        memset(&st_local, 0, sizeof(st_local));
        CHECK(p404(&pv_ft, 1, &st_local) == S_OK);
        CHECK(st_local.wYear == 2024 && (st_local.wMonth == 2 || st_local.wMonth == 3));

        // Negative: unsupported VT leaves output untouched.
        CHECK(p_InitPropVariantFromUInt32(42, &pv_u32) == S_OK);
        st.wYear = 1999;
        CHECK(p404(&pv_u32, 0, &st) == E_INVALIDARG);
        CHECK(st.wYear == 1999);
        CHECK(p404(NULL, 0, &st) == E_INVALIDARG);
        CHECK(p404(&pv_ft, 0, NULL) == E_POINTER);

        p_PropVariantClear(&pv_str);
        p_PropVariantClear(&pv_ft);
        p_PropVariantClear(&pv_date);
    }

    // ---- 4. #405 PSApplyPropertyChangeArray & #406 PSApplyPropertyChange ----
    {
        void *store = NULL;
        CHECK(p_PSCreateMemoryPropertyStore(&kIidPropStore, &store) == S_OK && store);

        RawPropertyKey k1 = { kFmtidStorage, 201 };
        RawPropertyKey k2 = { kFmtidStorage, 202 };
        RawPropVariant v1, v2;
        CHECK(p_InitPropVariantFromUInt32(10, &v1) == S_OK);
        CHECK(p_InitPropVariantFromUInt32(77, &v2) == S_OK);

        void *ch1 = NULL;
        CHECK(p_PSCreateSimplePropertyChange(0, &k1, &v1, &kIidPropChange, &ch1) == S_OK && ch1);

        RawPropVariant pv_old, pv_new;
        CHECK(p406(store, ch1, &pv_old, &pv_new) == S_OK);
        ULONG got = 0;
        CHECK(pv_old.vt == RAW_VT_EMPTY);
        CHECK(p_PropVariantToUInt32(&pv_new, &got) == S_OK && got == 10);
        p_PropVariantClear(&pv_old);
        p_PropVariantClear(&pv_new);

        // Re-applying identical value returns S_FALSE.
        CHECK(p406(store, ch1, &pv_old, &pv_new) == S_FALSE);
        CHECK(p_PropVariantToUInt32(&pv_old, &got) == S_OK && got == 10);
        p_PropVariantClear(&pv_old);
        p_PropVariantClear(&pv_new);

        // Apply 2-entry change array (unchanged k1 + new k2).
        RawPropertyKey keys[2] = { k1, k2 };
        int flags[2] = { 0, 0 };
        RawPropVariant vals[2] = { v1, v2 };
        void *arr = NULL;
        CHECK(p_PSCreatePropertyChangeArray(keys, flags, vals, 2, &kIidPropChangeArray, &arr) == S_OK && arr);
        CHECK(p405(arr, store) == S_OK);

        RawPropVariant read_k2;
        memset(&read_k2, 0, sizeof(read_k2));
        CHECK(((ps_get_val_fn)((ComIface *)store)->vt[5])(store, &k2, &read_k2) == S_OK);
        CHECK(p_PropVariantToUInt32(&read_k2, &got) == S_OK && got == 77);
        p_PropVariantClear(&read_k2);

        // Negative checks.
        CHECK(p405(NULL, store) == E_POINTER);
        CHECK(p406(store, ch1, &pv_old, &pv_old) == E_INVALIDARG);
        CHECK(p406(NULL, ch1, &pv_old, &pv_new) == E_POINTER);

        com_release(arr);
        com_release(ch1);
        com_release(store);
    }

    // ---- 5. #407 PSCreateMemoryPropertyStoreFromSerializedStorage ----
    {
        void *src_persist = NULL;
        void *src_store = NULL;
        CHECK(p_PSCreateMemoryPropertyStore(&kIidPersistSerialized, &src_persist) == S_OK && src_persist);
        CHECK(com_qi(src_persist, &kIidPropStore, &src_store) == S_OK && src_store);

        RawPropertyKey k = { kFmtidStorage, 12 };
        RawPropVariant pv;
        CHECK(p_InitPropVariantFromUInt32(9001, &pv) == S_OK);
        CHECK(((ps_set_val_fn)((ComIface *)src_store)->vt[6])(src_store, &k, &pv) == S_OK);

        BYTE *blob = NULL;
        DWORD cb = 0;
        CHECK(((persist_get_stg_fn)((ComIface *)src_persist)->vt[5])(src_persist, &blob, &cb) == S_OK);
        CHECK(blob != NULL && cb > 0);

        // Reconstruct read-only store (FPSPS_READONLY = 1).
        void *dst_store = NULL;
        CHECK(p407(blob, cb, 1, &kIidPropStore, &dst_store) == S_OK && dst_store);

        RawPropVariant out_pv;
        ULONG got = 0;
        memset(&out_pv, 0, sizeof(out_pv));
        CHECK(((ps_get_val_fn)((ComIface *)dst_store)->vt[5])(dst_store, &k, &out_pv) == S_OK);
        CHECK(p_PropVariantToUInt32(&out_pv, &got) == S_OK && got == 9001);
        p_PropVariantClear(&out_pv);

        CHECK(((ps_set_val_fn)((ComIface *)dst_store)->vt[6])(dst_store, &k, &pv) == HR_STG_ACCESSDENIED);

        // Negative checks.
        void *bad = (void *)(uintptr_t)0xdead;
        CHECK(p407(NULL, 16, 0, &kIidPropStore, &bad) == E_INVALIDARG && bad == NULL);
        CHECK(p407(NULL, 0, 0, &kIidPropStore, NULL) == E_POINTER);

        p_CoTaskMemFree(blob);
        com_release(dst_store);
        com_release(src_store);
        com_release(src_persist);
    }

    // ---- 6. #408 PSCreatePropertyKeyStore ----
    {
        RawPropertyKey k1 = { kFmtidStorage, 10 };
        RawPropertyKey k2 = { kFmtidStorage, 12 };
        RawPropertyKey k3 = { kFmtidStorage, 14 };
        BYTE init_raw[1 + 40];
        memcpy(init_raw + 1, &k1, 20);
        memcpy(init_raw + 21, &k2, 20);

        void *ks = NULL;
        CHECK(p408((const RawPropertyKey *)(init_raw + 1), 2, &kIidPropKeyStore, &ks) == S_OK && ks);

        int count = -1;
        CHECK(((pks_get_count_fn)((ComIface *)ks)->vt[3])(ks, &count) == S_OK && count == 2);

        RawPropertyKey got_k;
        CHECK(((pks_get_at_fn)((ComIface *)ks)->vt[4])(ks, 1, &got_k) == S_OK);
        CHECK(memcmp(&got_k, &k2, 20) == 0);
        CHECK(((pks_get_at_fn)((ComIface *)ks)->vt[4])(ks, 2, &got_k) == E_FAIL);

        CHECK(((pks_key_fn)((ComIface *)ks)->vt[7])(ks, &k1) == S_OK);
        CHECK(((pks_key_fn)((ComIface *)ks)->vt[7])(ks, &k3) == S_FALSE);

        CHECK(((pks_key_fn)((ComIface *)ks)->vt[5])(ks, &k3) == S_OK);
        CHECK(((pks_key_fn)((ComIface *)ks)->vt[7])(ks, &k3) == S_OK);

        CHECK(((pks_del_at_fn)((ComIface *)ks)->vt[6])(ks, 99) == E_INVALIDARG);
        CHECK(((pks_del_at_fn)((ComIface *)ks)->vt[6])(ks, 0) == S_OK);
        CHECK(((pks_key_fn)((ComIface *)ks)->vt[7])(ks, &k1) == S_FALSE);

        CHECK(((pks_key_fn)((ComIface *)ks)->vt[8])(ks, &k2) == S_OK);
        CHECK(((pks_key_fn)((ComIface *)ks)->vt[8])(ks, &k2) == S_OK);
        CHECK(((pks_get_count_fn)((ComIface *)ks)->vt[3])(ks, &count) == S_OK && count == 1);

        void *marshal = NULL;
        CHECK(com_qi(ks, &kIidMarshal, &marshal) == S_OK && marshal);
        com_release(marshal);
        com_release(ks);

        // Negative checks.
        void *bad = (void *)(uintptr_t)0xdead;
        CHECK(p408(NULL, 0, &kIidBogus, &bad) == E_NOINTERFACE && bad == NULL);
        CHECK(p408(NULL, 2, &kIidPropKeyStore, &bad) == E_INVALIDARG && bad == NULL);
        CHECK(p408(NULL, 0, &kIidPropKeyStore, NULL) == E_POINTER);
    }

    // ---- 7. #411 InitPropVariantFromStream & #412 PropVariantToStreamObjectAsBlob ----
    {
        static const BYTE kPayload[] = "guest-propsys-stream-blob-411-412";
        const ULONG kLen = (ULONG)(sizeof(kPayload) - 1);

        // Test #411 against a guest-implemented COM IStream mock.
        GuestStream gs = { g_guest_stream_vtbl, 1, kPayload, kLen, 0, FALSE };
        RawPropVariant pv_blob;
        CHECK(p411(&gs, &pv_blob) == S_OK);
        CHECK(pv_blob.vt == RAW_VT_BLOB && pv_blob.u.vec.count == kLen);
        CHECK(memcmp(pv_blob.u.vec.ptr, kPayload, kLen) == 0);

        // Roundtrip VT_BLOB back to an IStream via #412.
        void *out_stm = NULL;
        CHECK(p412(&pv_blob, &kIidStream, &out_stm) == S_OK && out_stm);
        BYTE read_back[64];
        ULONG got_read = 0;
        CHECK(((stm_read_fn)((ComIface *)out_stm)->vt[3])(out_stm, read_back, kLen, &got_read) == S_OK);
        CHECK(got_read == kLen && memcmp(read_back, kPayload, kLen) == 0);
        com_release(out_stm);

        // Also test #411 with SHCreateMemStream.
        void *mem_stm = p_SHCreateMemStream(kPayload, kLen);
        CHECK(mem_stm != NULL);
        RawPropVariant pv_blob2;
        CHECK(p411(mem_stm, &pv_blob2) == S_OK);
        CHECK(pv_blob2.vt == RAW_VT_BLOB && pv_blob2.u.vec.count == kLen);
        p_PropVariantClear(&pv_blob2);
        com_release(mem_stm);

        // Negative #411: short read clears pv and returns E_UNEXPECTED.
        GuestStream gs_short = { g_guest_stream_vtbl, 1, kPayload, kLen, 0, TRUE };
        RawPropVariant pv_fail;
        CHECK(p411(&gs_short, &pv_fail) == E_UNEXPECTED);
        CHECK(pv_fail.vt == RAW_VT_EMPTY);
        CHECK(p411(NULL, &pv_fail) == E_INVALIDARG);
        CHECK(p411(&gs, NULL) == E_INVALIDARG);

        // Negative #412: non-blob -> E_NOTIMPL; empty blob -> E_INVALIDARG.
        RawPropVariant pv_u32, pv_empty_blob;
        CHECK(p_InitPropVariantFromUInt32(7, &pv_u32) == S_OK);
        void *bad = (void *)(uintptr_t)0xdead;
        CHECK(p412(&pv_u32, &kIidStream, &bad) == E_NOTIMPL && bad == NULL);
        memset(&pv_empty_blob, 0, sizeof(pv_empty_blob));
        pv_empty_blob.vt = RAW_VT_BLOB;
        CHECK(p412(&pv_empty_blob, &kIidStream, &bad) == E_INVALIDARG && bad == NULL);

        p_PropVariantClear(&pv_blob);
    }

    // ---- 8. #413 PSCreateAdapterFromObject & #414 PSCreateAdapterFromObjectArray ----
    {
        void *s1 = NULL, *s2 = NULL;
        CHECK(p_PSCreateMemoryPropertyStore(&kIidPropStore, &s1) == S_OK && s1);
        CHECK(p_PSCreateMemoryPropertyStore(&kIidPropStore, &s2) == S_OK && s2);

        RawPropertyKey k1 = { kFmtidStorage, 10 };
        RawPropertyKey k2 = { kFmtidStorage, 12 };
        RawPropVariant v1, v2;
        CHECK(p_InitPropVariantFromUInt32(111, &v1) == S_OK);
        CHECK(p_InitPropVariantFromUInt32(222, &v2) == S_OK);
        CHECK(((ps_set_val_fn)((ComIface *)s1)->vt[6])(s1, &k1, &v1) == S_OK);
        CHECK(((ps_set_val_fn)((ComIface *)s2)->vt[6])(s2, &k2, &v2) == S_OK);

        void *adp1 = NULL;
        CHECK(p413(s1, 0, &kIidPropSetStorage, &adp1) == S_OK && adp1);
        com_release(adp1);
        CHECK(p413(NULL, 0, &kIidPropSetStorage, &adp1) == E_POINTER && adp1 == NULL);

        void *objs[2] = { s1, s2 };
        void *adp2 = NULL;
        CHECK(p414(objs, 0, 0, &kIidPropStore, &adp2) == E_FAIL && adp2 == NULL);
        CHECK(p414(objs, 2, 2, &kIidPropStore, &adp2) == HR_STG_ACCESSDENIED && adp2 == NULL);
        CHECK(p414(objs, 1, 0, &kIidPropStore, &adp2) == S_OK && adp2);
        com_release(adp2);

        CHECK(p414(objs, 2, 0, &kIidPropStore, &adp2) == S_OK && adp2);
        RawPropVariant out_pv;
        ULONG got = 0;
        memset(&out_pv, 0, sizeof(out_pv));
        CHECK(((ps_get_val_fn)((ComIface *)adp2)->vt[5])(adp2, &k2, &out_pv) == S_OK);
        CHECK(p_PropVariantToUInt32(&out_pv, &got) == S_OK && got == 222);
        p_PropVariantClear(&out_pv);

        com_release(adp2);
        com_release(s1);
        com_release(s2);
    }

    // ---- 9. #418 PSGetKindForExtension (guest-local HKLM KindMap) ----
    {
        HKEY hk = NULL;
        CHECK(p_RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\KindMap",
            0, NULL, 0, KEY_READ | KEY_WRITE, NULL, &hk, NULL) == ERROR_SUCCESS);
        const WCHAR kind_val[] = L"Document;Photo";
        CHECK(p_RegSetValueExW(
            hk, L".gpretail_c", 0, REG_SZ,
            (const BYTE *)kind_val, (DWORD)sizeof(kind_val)) == ERROR_SUCCESS);

        LPWSTR got_kind = NULL;
        CHECK(p418(L".GPRETAIL_C", &got_kind) == S_OK);
        CHECK(got_kind != NULL && wcscmp(got_kind, L"document;photo") == 0);
        p_CoTaskMemFree(got_kind);

        p_RegDeleteValueW(hk, L".gpretail_c");
        p_RegCloseKey(hk);

        got_kind = (LPWSTR)(uintptr_t)0xdead;
        CHECK(p418(L".GPRETAIL_C", &got_kind) == HR_ERROR_NO_DATA && got_kind == NULL);
        CHECK(p418(L"", &got_kind) == HR_ELEMENTNOTFOUND && got_kind == NULL);

        WCHAR long_ext[262];
        for (int i = 0; i < 260; i++) long_ext[i] = L'x';
        long_ext[260] = 0;
        CHECK(p418(long_ext, &got_kind) == HR_INSUFFICIENT_BUFFER && got_kind == NULL);
        CHECK(p418(L".txt", NULL) == E_POINTER);
    }

    // ---- 10. #420 SHFormatDateTimeW, #421 StrFormatByteSizeW, #422 StrFormatKBSizeW ----
    {
        FILETIME ft_zero = { 0, 0 };
        FILETIME ft_fat  = { 0xE1D58000u, 0x01A8E79Fu };
        FILETIME ft_ok   = { 0x20000000u, 0x01DA6B20u };
        WCHAR buf[64];

        buf[0] = L'Z';
        CHECK(p420(&ft_zero, NULL, buf, 64) == 0 && buf[0] == 0);
        buf[0] = L'Z';
        CHECK(p420(&ft_fat, NULL, buf, 64) == 0 && buf[0] == 0);
        CHECK(p420(&ft_ok, NULL, buf, 0) == 0);

        DWORD dt_flags = 0x3;
        int n = p420(&ft_ok, &dt_flags, buf, 64);
        CHECK(n > 0 && wcslen(buf) > 0);

        CHECK(p421(0, buf, 64) == buf && wcscmp(buf, L"0 bytes") == 0);
        CHECK(p421(1023, buf, 64) == buf && wcscmp(buf, L"1023 bytes") == 0);
        CHECK(p421(1024, buf, 64) == buf && wcscmp(buf, L"1.00 KB") == 0);
        CHECK(p421(1536, buf, 64) == buf && wcscmp(buf, L"1.50 KB") == 0);
        CHECK(p421(15360, buf, 64) == buf && wcscmp(buf, L"15.0 KB") == 0);
        CHECK(p421(102400, buf, 64) == buf && wcscmp(buf, L"100 KB") == 0);
        CHECK(p421(1023999, buf, 64) == buf && wcscmp(buf, L"999 KB") == 0);
        CHECK(p421(1024000, buf, 64) == buf && wcscmp(buf, L"0.97 MB") == 0);
        CHECK(p421(1048576, buf, 64) == buf && wcscmp(buf, L"1.00 MB") == 0);
        CHECK(p421(1024, buf, 5) == buf && wcscmp(buf, L"1.00") == 0);
        CHECK(p421(1024, NULL, 64) == NULL);
        CHECK(p421(1024, buf, 0) == buf);

        CHECK(p422(0, buf, 64) == buf && wcscmp(buf, L"0 KB") == 0);
        CHECK(p422(1, buf, 64) == buf && wcscmp(buf, L"1 KB") == 0);
        CHECK(p422(1024, buf, 64) == buf && wcscmp(buf, L"1 KB") == 0);
        CHECK(p422(1025, buf, 64) == buf && wcscmp(buf, L"2 KB") == 0);
        CHECK(p422(1048576, buf, 64) == buf && wcscmp(buf, L"1,024 KB") == 0);
        CHECK(p422(1024, NULL, 64) == NULL);
        CHECK(p422(1024, buf, 0) == buf);
    }

    p_CoUninitialize();
    puts("PASS zero_propsys_retail");
    return 0;
}
