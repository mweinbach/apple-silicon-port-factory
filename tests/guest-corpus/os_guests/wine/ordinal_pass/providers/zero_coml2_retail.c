// Dynamic Win64 guest test for verified retail x64 coml2.dll ordinal-only
// exports (pass42-coml2.map, Microsoft coml2.dll 10.0.26100.1150, SHA-256
// 6f49a55e4b1fc7f893727e8d45c5fe223cd2eff59cac43e2cc6ed9e621ce0718):
//   #1  StgOpenAsyncDocfileOnIFillLockBytes
//   #2  StgGetIFillLockBytesOnILockBytes
//   #3  StgGetIFillLockBytesOnFile
//   #4  StgConvertVariantToProperty
//   #5  StgConvertPropertyToVariant
//   #6  StgPropertyLengthAsVariant
//   #7  StgOpenStorageOnHandle
//   #8  StgPropVariantChangeType
//   #11 DfGetClass
//   #12 GetDocumentBitStg
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <objidl.h>
#include <oleauto.h>
#include <propidl.h>
#include <stdint.h>
#include <string.h>

#define ORD(m, n) ((void *)GetProcAddress((m), MAKEINTRESOURCEA(n)))
#define SYM(m, name) ((void *)GetProcAddress((m), #name))

#ifndef STG_E_FILENOTFOUND
#define STG_E_FILENOTFOUND ((HRESULT)0x80030002L)
#endif
#ifndef STG_E_INVALIDHANDLE
#define STG_E_INVALIDHANDLE ((HRESULT)0x80030006L)
#endif
#ifndef STG_E_INVALIDPOINTER
#define STG_E_INVALIDPOINTER ((HRESULT)0x80030009L)
#endif
#ifndef STG_E_READFAULT
#define STG_E_READFAULT ((HRESULT)0x8003001EL)
#endif
#ifndef STG_E_INVALIDHEADER
#define STG_E_INVALIDHEADER ((HRESULT)0x800300FBL)
#endif
#ifndef STG_E_INVALIDFLAG
#define STG_E_INVALIDFLAG ((HRESULT)0x800300FFL)
#endif
#ifndef DISP_E_TYPEMISMATCH
#define DISP_E_TYPEMISMATCH ((HRESULT)0x80020005L)
#endif

_Static_assert(sizeof(PROPVARIANT) == 24, "Win64 PROPVARIANT size");

static const GUID G_IID_IUnknown = {
    0x00000000, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID G_IID_ILockBytes = {
    0x0000000A, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID G_IID_IStorage = {
    0x0000000B, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID G_IID_IStream = {
    0x0000000C, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID G_IID_IPropertySetStorage = {
    0x0000013A, 0x0000, 0x0000, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID G_IID_Bogus = {
    0xFFFFFFFF, 0xFFFF, 0xFFFF, {0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF}};

static const GUID G_CLSID_1 = {
    0xA1B2C3D4, 0xE5F6, 0x4708, {0x89, 0xAB, 0xCD, 0xEF, 0x01, 0x23, 0x45, 0x67}};
static const GUID G_CLSID_2 = {
    0x01020304, 0x0506, 0x0708, {0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10}};
static const GUID G_CLSID_Prop = {
    0x11223344, 0x5566, 0x7788, {0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x00}};

// Function pointer typedefs matching verified retail coml2.dll x64 ABIs.
typedef HRESULT (WINAPI *fn_stg_open_async)(IFillLockBytes *, DWORD, DWORD, IStorage **);
typedef HRESULT (WINAPI *fn_stg_get_flb_lb)(ILockBytes *, IFillLockBytes **);
typedef HRESULT (WINAPI *fn_stg_get_flb_file)(LPCWSTR, IFillLockBytes **);
typedef BYTE *  (WINAPI *fn_stg_var_to_prop)(
    const PROPVARIANT *, USHORT, BYTE *, ULONG *, PROPID, BOOLEAN, ULONG *);
typedef BOOLEAN (WINAPI *fn_stg_prop_to_var)(const BYTE *, USHORT, PROPVARIANT *, void *);
typedef ULONG   (WINAPI *fn_stg_prop_len_var)(const BYTE *, ULONG, USHORT, BYTE);
typedef HRESULT (WINAPI *fn_stg_open_on_handle)(HANDLE, DWORD, void *, void *, REFIID, void **);
typedef HRESULT (WINAPI *fn_stg_pv_change_type)(
    PROPVARIANT *, const PROPVARIANT *, LCID, USHORT, VARTYPE);
typedef HRESULT (WINAPI *fn_df_get_class)(HANDLE, CLSID *);
typedef HRESULT (WINAPI *fn_get_doc_bit_stg)(IStorage *);

// Support APIs resolved dynamically.
typedef HRESULT (WINAPI *fn_create_ilb_hglobal)(HGLOBAL, BOOL, ILockBytes **);
typedef HRESULT (WINAPI *fn_stg_create_docfile)(LPCWSTR, DWORD, DWORD, IStorage **);
typedef HRESULT (WINAPI *fn_stg_create_docfile_lb)(ILockBytes *, DWORD, DWORD, IStorage **);
typedef HRESULT (WINAPI *fn_stg_open_stg_lb)(
    ILockBytes *, IStorage *, DWORD, SNB, DWORD, IStorage **);
typedef HRESULT (WINAPI *fn_write_class_stg)(IStorage *, REFCLSID);
typedef HRESULT (WINAPI *fn_get_convert_stg)(IStorage *);
typedef HRESULT (WINAPI *fn_pv_clear)(PROPVARIANT *);
typedef LPVOID  (WINAPI *fn_cotask_alloc)(SIZE_T);
typedef void    (WINAPI *fn_cotask_free)(LPVOID);
typedef HRESULT (WINAPI *fn_sa_access)(SAFEARRAY *, void **);
typedef HRESULT (WINAPI *fn_sa_unaccess)(SAFEARRAY *);

// ---------------------------------------------------------------------------
// Reentrant guest PMemoryAllocator for #5 StgConvertPropertyToVariant
// ---------------------------------------------------------------------------
typedef struct GuestPool GuestPool;
typedef struct {
    void *(WINAPI *allocate)(GuestPool *, ULONG);
    void  (WINAPI *release)(GuestPool *, void *);
} GuestPoolVtbl;
struct GuestPool {
    const GuestPoolVtbl *vtbl;
    ULONG alloc_calls;
    ULONG free_calls;
};

static fn_cotask_alloc g_cotask_alloc = NULL;
static fn_cotask_free g_cotask_free = NULL;

static void *WINAPI pool_alloc(GuestPool *p, ULONG cb) {
    p->alloc_calls++;
    return g_cotask_alloc(cb);
}
static void WINAPI pool_free(GuestPool *p, void *ptr) {
    p->free_calls++;
    g_cotask_free(ptr);
}
static const GuestPoolVtbl g_pool_vtbl = {pool_alloc, pool_free};

// ---------------------------------------------------------------------------
// Reentrant guest IStorage + IStream for #12 GetDocumentBitStg
// ---------------------------------------------------------------------------
typedef struct {
    IStreamVtbl *lpVtbl;
    LONG refs;
    BYTE data[8];
    ULONG len;
    ULONG pos;
    ULONG seek_calls;
    ULONG read_calls;
} GuestOleStream;

static HRESULT STDMETHODCALLTYPE gstm_qi(IStream *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!memcmp(riid, &G_IID_IUnknown, sizeof(GUID)) ||
        !memcmp(riid, &G_IID_IStream, sizeof(GUID))) {
        self->lpVtbl->AddRef(self);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gstm_addref(IStream *self) {
    return (ULONG)InterlockedIncrement(&((GuestOleStream *)self)->refs);
}
static ULONG STDMETHODCALLTYPE gstm_release(IStream *self) {
    return (ULONG)InterlockedDecrement(&((GuestOleStream *)self)->refs);
}
static HRESULT STDMETHODCALLTYPE gstm_read(IStream *self, void *pv, ULONG cb, ULONG *pcbRead) {
    GuestOleStream *s = (GuestOleStream *)self;
    s->read_calls++;
    if (pcbRead) *pcbRead = 0;
    if (!pv && cb > 0) return STG_E_INVALIDPOINTER;
    ULONG avail = (s->pos < s->len) ? (s->len - s->pos) : 0;
    if (avail > cb) avail = cb;
    if (avail > 0) {
        memcpy(pv, s->data + s->pos, avail);
        s->pos += avail;
    }
    if (pcbRead) *pcbRead = avail;
    return (avail == cb) ? S_OK : S_FALSE;
}
static HRESULT STDMETHODCALLTYPE gstm_seek(
    IStream *self, LARGE_INTEGER move, DWORD origin, ULARGE_INTEGER *newPos) {
    GuestOleStream *s = (GuestOleStream *)self;
    s->seek_calls++;
    if (origin != STREAM_SEEK_SET || move.QuadPart < 0 || (ULONGLONG)move.QuadPart > s->len) {
        return E_INVALIDARG;
    }
    s->pos = (ULONG)move.QuadPart;
    if (newPos) newPos->QuadPart = s->pos;
    return S_OK;
}

static IStreamVtbl g_guest_stm_vtbl = {
    .QueryInterface = gstm_qi,
    .AddRef = gstm_addref,
    .Release = gstm_release,
    .Read = gstm_read,
    .Seek = gstm_seek,
};

typedef struct {
    IStorageVtbl *lpVtbl;
    LONG refs;
    GuestOleStream *stream;
    ULONG open_calls;
    BOOL saw_ole_name;
} GuestOleStorage;

static HRESULT STDMETHODCALLTYPE gstg_qi(IStorage *self, REFIID riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!memcmp(riid, &G_IID_IUnknown, sizeof(GUID)) ||
        !memcmp(riid, &G_IID_IStorage, sizeof(GUID))) {
        self->lpVtbl->AddRef(self);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE gstg_addref(IStorage *self) {
    return (ULONG)InterlockedIncrement(&((GuestOleStorage *)self)->refs);
}
static ULONG STDMETHODCALLTYPE gstg_release(IStorage *self) {
    return (ULONG)InterlockedDecrement(&((GuestOleStorage *)self)->refs);
}
static HRESULT STDMETHODCALLTYPE gstg_open_stm(
    IStorage *self, const OLECHAR *name, void *r1, DWORD mode, DWORD r2, IStream **pp) {
    (void)r1; (void)mode; (void)r2;
    GuestOleStorage *st = (GuestOleStorage *)self;
    st->open_calls++;
    if (!pp) return STG_E_INVALIDPOINTER;
    *pp = NULL;
    const WCHAR expected[5] = {1, L'O', L'l', L'e', 0};
    if (name && memcmp(name, expected, sizeof(expected)) == 0) {
        st->saw_ole_name = TRUE;
        st->stream->pos = 0;
        st->stream->lpVtbl->AddRef((IStream *)st->stream);
        *pp = (IStream *)st->stream;
        return S_OK;
    }
    return STG_E_FILENOTFOUND;
}

static IStorageVtbl g_guest_stg_vtbl = {
    .QueryInterface = gstg_qi,
    .AddRef = gstg_addref,
    .Release = gstg_release,
    .OpenStream = gstg_open_stm,
};

static void make_temp_path(WCHAR *out, size_t cap, const WCHAR *suffix) {
    WCHAR dir[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    if (n == 0 || n >= MAX_PATH - 64) {
        wcscpy(dir, L"C:\\Windows\\Temp\\");
        CreateDirectoryW(L"C:\\Windows", NULL);
        CreateDirectoryW(L"C:\\Windows\\Temp", NULL);
    }
    _snwprintf(out, cap, L"%lszero_coml2_retail_%lu_%ls",
               dir, (unsigned long)GetCurrentProcessId(), suffix);
    out[cap - 1] = 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE coml2 = LoadLibraryW(L"coml2.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    HMODULE oleaut = LoadLibraryW(L"oleaut32.dll");
    CHECK(k32 && coml2 && ole32 && oleaut);
    CHECK(is_port_builtin(k32) && is_port_builtin(coml2) && is_port_builtin(ole32));

    // 1. Resolve all 10 verified ordinal-only exports by ordinal and verify
    //    their debug-symbol names and "#N" strings do NOT resolve by name.
    fn_stg_open_async     p_open_async   = (fn_stg_open_async)ORD(coml2, 1);
    fn_stg_get_flb_lb     p_get_flb_lb   = (fn_stg_get_flb_lb)ORD(coml2, 2);
    fn_stg_get_flb_file   p_get_flb_file = (fn_stg_get_flb_file)ORD(coml2, 3);
    fn_stg_var_to_prop    p_var_to_prop  = (fn_stg_var_to_prop)ORD(coml2, 4);
    fn_stg_prop_to_var    p_prop_to_var  = (fn_stg_prop_to_var)ORD(coml2, 5);
    fn_stg_prop_len_var   p_prop_len_var = (fn_stg_prop_len_var)ORD(coml2, 6);
    fn_stg_open_on_handle p_open_handle  = (fn_stg_open_on_handle)ORD(coml2, 7);
    fn_stg_pv_change_type p_pv_change    = (fn_stg_pv_change_type)ORD(coml2, 8);
    fn_df_get_class       p_df_get_class = (fn_df_get_class)ORD(coml2, 11);
    fn_get_doc_bit_stg    p_get_doc_bit  = (fn_get_doc_bit_stg)ORD(coml2, 12);

    void *ords[10] = {
        (void *)p_open_async, (void *)p_get_flb_lb, (void *)p_get_flb_file,
        (void *)p_var_to_prop, (void *)p_prop_to_var, (void *)p_prop_len_var,
        (void *)p_open_handle, (void *)p_pv_change, (void *)p_df_get_class,
        (void *)p_get_doc_bit,
    };
    for (int i = 0; i < 10; i++) {
        CHECK(ords[i] != NULL);
        for (int j = i + 1; j < 10; j++) {
            CHECK(ords[i] != ords[j]);
        }
    }

    const char *noname_forbidden[] = {
        "StgOpenAsyncDocfileOnIFillLockBytes",
        "StgGetIFillLockBytesOnILockBytes",
        "StgGetIFillLockBytesOnFile",
        "StgConvertVariantToProperty",
        "StgConvertPropertyToVariant",
        "StgPropertyLengthAsVariant",
        "StgOpenStorageOnHandle",
        "StgPropVariantChangeType",
        "DfGetClass",
        "GetDocumentBitStg",
        "#1", "#2", "#3", "#4", "#5", "#6", "#7", "#8", "#11", "#12",
    };
    for (size_t i = 0; i < sizeof(noname_forbidden) / sizeof(noname_forbidden[0]); i++) {
        CHECK(GetProcAddress(coml2, noname_forbidden[i]) == NULL);
    }

    // Named coml2 / ole32 / oleaut32 helpers.
    fn_create_ilb_hglobal   p_create_ilb   = (fn_create_ilb_hglobal)SYM(coml2, CreateILockBytesOnHGlobal);
    fn_stg_create_docfile   p_create_df    = (fn_stg_create_docfile)SYM(coml2, StgCreateDocfile);
    fn_stg_create_docfile_lb p_create_dflb = (fn_stg_create_docfile_lb)SYM(coml2, StgCreateDocfileOnILockBytes);
    fn_stg_open_stg_lb      p_open_stglb   = (fn_stg_open_stg_lb)SYM(coml2, StgOpenStorageOnILockBytes);
    fn_write_class_stg      p_write_cls    = (fn_write_class_stg)SYM(coml2, WriteClassStg);
    fn_get_convert_stg      p_get_conv     = (fn_get_convert_stg)SYM(coml2, GetConvertStg);
    fn_pv_clear             p_pv_clear     = (fn_pv_clear)SYM(ole32, PropVariantClear);
    g_cotask_alloc                         = (fn_cotask_alloc)SYM(ole32, CoTaskMemAlloc);
    g_cotask_free                          = (fn_cotask_free)SYM(ole32, CoTaskMemFree);
    fn_sa_access            p_sa_access    = (fn_sa_access)SYM(oleaut, SafeArrayAccessData);
    fn_sa_unaccess          p_sa_unaccess  = (fn_sa_unaccess)SYM(oleaut, SafeArrayUnaccessData);
    CHECK(p_create_ilb && p_create_df && p_create_dflb && p_open_stglb);
    CHECK(p_write_cls && p_get_conv && p_pv_clear && g_cotask_alloc && g_cotask_free);
    CHECK(p_sa_access && p_sa_unaccess);

    // -----------------------------------------------------------------------
    // 2. Ordinals #1, #2, #3: IFillLockBytes & StgOpenAsyncDocfileOnIFillLockBytes
    // -----------------------------------------------------------------------
    {
        ILockBytes *src_lb = NULL;
        CHECK(p_create_ilb(NULL, TRUE, &src_lb) == S_OK && src_lb);
        IStorage *src_stg = NULL;
        CHECK(p_create_dflb(src_lb, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, &src_stg) == S_OK);
        IStream *stm = NULL;
        CHECK(src_stg->lpVtbl->CreateStream(
            src_stg, L"Data", STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, 0, &stm) == S_OK);
        const char msg[] = "coml2-async-ok";
        ULONG nw = 0;
        CHECK(stm->lpVtbl->Write(stm, msg, (ULONG)sizeof(msg) - 1, &nw) == S_OK && nw == sizeof(msg) - 1);
        stm->lpVtbl->Release(stm);
        CHECK(src_stg->lpVtbl->Commit(src_stg, 0) == S_OK);
        src_stg->lpVtbl->Release(src_stg);

        STATSTG stat;
        memset(&stat, 0, sizeof(stat));
        CHECK(src_lb->lpVtbl->Stat(src_lb, &stat, STATFLAG_NONAME) == S_OK);
        ULONG cfb_len = (ULONG)stat.cbSize.QuadPart;
        CHECK(cfb_len >= 1024 && cfb_len <= 65536);
        BYTE *cfb = (BYTE *)HeapAlloc(GetProcessHeap(), 0, cfb_len);
        CHECK(cfb != NULL);
        ULARGE_INTEGER zero_off = {0};
        ULONG nr = 0;
        CHECK(src_lb->lpVtbl->ReadAt(src_lb, zero_off, cfb, cfb_len, &nr) == S_OK && nr == cfb_len);
        src_lb->lpVtbl->Release(src_lb);

        // #2 StgGetIFillLockBytesOnILockBytes with unaligned output pointer.
        ILockBytes *dst_lb = NULL;
        CHECK(p_create_ilb(NULL, TRUE, &dst_lb) == S_OK);
        BYTE raw_flb[sizeof(void *) + 4];
        memset(raw_flb, 0xAA, sizeof(raw_flb));
        IFillLockBytes **unaligned_flb = (IFillLockBytes **)(void *)(raw_flb + 1);
        CHECK(p_get_flb_lb(dst_lb, unaligned_flb) == S_OK);
        CHECK(raw_flb[0] == 0xAA && raw_flb[1 + sizeof(void *)] == 0xAA);
        IFillLockBytes *flb_mem = NULL;
        memcpy(&flb_mem, raw_flb + 1, sizeof(flb_mem));
        CHECK(flb_mem != NULL);

        ULONG filled = 0;
        CHECK(flb_mem->lpVtbl->FillAppend(flb_mem, cfb, cfb_len, &filled) == S_OK && filled == cfb_len);
        CHECK(flb_mem->lpVtbl->Terminate(flb_mem, FALSE) == S_OK);

        // #1 rejects non-file IFillLockBytes with E_INVALIDARG.
        IStorage *bad_async = (IStorage *)(uintptr_t)0x1234;
        CHECK(p_open_async(flb_mem, STGM_READ | STGM_SHARE_DENY_WRITE, 0, &bad_async) == E_INVALIDARG);
        CHECK(bad_async == NULL);

        // QI for ILockBytes on #2 wrapper and read back via StgOpenStorageOnILockBytes.
        ILockBytes *lb_view = NULL;
        CHECK(flb_mem->lpVtbl->QueryInterface(flb_mem, &G_IID_ILockBytes, (void **)&lb_view) == S_OK);
        IStorage *sync_stg = NULL;
        CHECK(p_open_stglb(lb_view, NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, NULL, 0, &sync_stg) == S_OK);
        IStream *sync_stm = NULL;
        CHECK(sync_stg->lpVtbl->OpenStream(sync_stg, L"Data", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &sync_stm) == S_OK);
        char got[32] = {0};
        CHECK(sync_stm->lpVtbl->Read(sync_stm, got, sizeof(got), &nr) == S_FALSE && nr == sizeof(msg) - 1);
        CHECK(memcmp(got, msg, sizeof(msg) - 1) == 0);
        sync_stm->lpVtbl->Release(sync_stm);
        sync_stg->lpVtbl->Release(sync_stg);
        lb_view->lpVtbl->Release(lb_view);
        flb_mem->lpVtbl->Release(flb_mem);
        dst_lb->lpVtbl->Release(dst_lb);

        // #3 StgGetIFillLockBytesOnFile + #1 StgOpenAsyncDocfileOnIFillLockBytes.
        WCHAR fill_path[MAX_PATH];
        make_temp_path(fill_path, MAX_PATH, L"fill.stg");
        HANDLE hf = CreateFileW(
            fill_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
            NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        CloseHandle(hf);

        memset(raw_flb, 0xBB, sizeof(raw_flb));
        CHECK(p_get_flb_file(fill_path, unaligned_flb) == S_OK);
        CHECK(raw_flb[0] == 0xBB && raw_flb[1 + sizeof(void *)] == 0xBB);
        IFillLockBytes *flb_file = NULL;
        memcpy(&flb_file, raw_flb + 1, sizeof(flb_file));
        CHECK(flb_file != NULL);

        filled = 0;
        CHECK(flb_file->lpVtbl->FillAppend(flb_file, cfb, cfb_len, &filled) == S_OK && filled == cfb_len);
        CHECK(flb_file->lpVtbl->Terminate(flb_file, FALSE) == S_OK);

        BYTE raw_stg[sizeof(void *) + 4];
        memset(raw_stg, 0xCC, sizeof(raw_stg));
        IStorage **unaligned_stg = (IStorage **)(void *)(raw_stg + 1);
        CHECK(p_open_async(flb_file, STGM_READ | STGM_SHARE_DENY_WRITE, 0, unaligned_stg) == S_OK);
        CHECK(raw_stg[0] == 0xCC && raw_stg[1 + sizeof(void *)] == 0xCC);
        IStorage *async_stg = NULL;
        memcpy(&async_stg, raw_stg + 1, sizeof(async_stg));
        CHECK(async_stg != NULL);

        IStream *astm = NULL;
        CHECK(async_stg->lpVtbl->OpenStream(
            async_stg, L"Data", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &astm) == S_OK);
        memset(got, 0, sizeof(got));
        CHECK(astm->lpVtbl->Read(astm, got, sizeof(got), &nr) == S_FALSE && nr == sizeof(msg) - 1);
        CHECK(memcmp(got, msg, sizeof(msg) - 1) == 0);
        astm->lpVtbl->Release(astm);
        async_stg->lpVtbl->Release(async_stg);
        flb_file->lpVtbl->Release(flb_file);

        // #3 rejects UNC paths honestly.
        IFillLockBytes *unc_flb = (IFillLockBytes *)(uintptr_t)0x5678;
        CHECK(p_get_flb_file(L"\\\\server\\share\\file.stg", &unc_flb) == E_NOTIMPL);
        CHECK(unc_flb == NULL);

        DeleteFileW(fill_path);
        HeapFree(GetProcessHeap(), 0, cfb);
    }

    // -----------------------------------------------------------------------
    // 3. Ordinals #4, #5, #6: Serialized Property Conversion & Length
    // -----------------------------------------------------------------------
    {
        GuestPool pool = {&g_pool_vtbl, 0, 0};
        // Nested VT_VECTOR | VT_VARIANT: [VT_I4(23), VT_VECTOR | VT_LPWSTR(["a", "b"])]
        const DWORD values[10] = {
            VT_VECTOR | VT_VARIANT, 2,
            VT_I4, 23,
            VT_VECTOR | VT_LPWSTR, 2, 2, L'a', 2, L'b',
        };
        // #6 StgPropertyLengthAsVariant on unaligned input buffer:
        // align8(2 * 24) + align8(2 * 8) + align8(4) + align8(4) = 48 + 16 + 8 + 8 = 80.
        BYTE unaligned_in[sizeof(values) + 4];
        memset(unaligned_in, 0xEE, sizeof(unaligned_in));
        memcpy(unaligned_in + 1, values, sizeof(values));
        CHECK(p_prop_len_var(unaligned_in + 1, (ULONG)sizeof(values), 1200, 0) == 80u);

        // #5 StgConvertPropertyToVariant into unaligned PROPVARIANT with reentrant GuestPool.
        BYTE raw_pv[sizeof(PROPVARIANT) + 4];
        memset(raw_pv, 0xDD, sizeof(raw_pv));
        PROPVARIANT *out_pv = (PROPVARIANT *)(void *)(raw_pv + 1);
        CHECK(p_prop_to_var(unaligned_in + 1, 1200, out_pv, &pool) == FALSE);
        CHECK(pool.alloc_calls == 4u);
        CHECK(raw_pv[0] == 0xDD && raw_pv[1 + sizeof(PROPVARIANT)] == 0xDD);

        PROPVARIANT pv;
        memcpy(&pv, raw_pv + 1, sizeof(pv));
        CHECK(pv.vt == (VT_VECTOR | VT_VARIANT) && pv.capropvar.cElems == 2);
        CHECK(pv.capropvar.pElems[0].vt == VT_I4 && pv.capropvar.pElems[0].lVal == 23);
        CHECK(pv.capropvar.pElems[1].vt == (VT_VECTOR | VT_LPWSTR));
        CHECK(pv.capropvar.pElems[1].calpwstr.cElems == 2);
        CHECK(wcscmp(pv.capropvar.pElems[1].calpwstr.pElems[0], L"a") == 0);
        CHECK(wcscmp(pv.capropvar.pElems[1].calpwstr.pElems[1], L"b") == 0);

        // #4 StgConvertVariantToProperty size query + unaligned serialization roundtrip.
        BYTE ser_buf[sizeof(values) + 4];
        memset(ser_buf, 0xFE, sizeof(ser_buf));
        ULONG len = 0, indirect = 9;
        CHECK(p_var_to_prop(out_pv, 1200, NULL, &len, 2, FALSE, &indirect) == NULL);
        CHECK(len == sizeof(values) && indirect == 9);
        CHECK(p_var_to_prop(out_pv, 1200, ser_buf + 1, &len, 2, FALSE, &indirect) == ser_buf + 1);
        CHECK(memcmp(ser_buf + 1, values, sizeof(values)) == 0);
        CHECK(ser_buf[0] == 0xFE && ser_buf[1 + sizeof(values)] == 0xFE);
        CHECK(p_pv_clear(out_pv) == S_OK);

        // Additional #6 auxiliary length checks: VT_I4 (0), VT_LPWSTR "hello" (16), VT_CLSID (16), VT_BLOB(10) (16).
        const DWORD pkt_i4[2] = {VT_I4, 77};
        CHECK(p_prop_len_var((const BYTE *)pkt_i4, sizeof(pkt_i4), 1200, 0) == 0u);

        PROPVARIANT pv_w;
        memset(&pv_w, 0, sizeof(pv_w));
        pv_w.vt = VT_LPWSTR;
        pv_w.pwszVal = (LPWSTR)L"hello";
        ULONG cb_w = 0;
        CHECK(p_var_to_prop(&pv_w, 1200, NULL, &cb_w, 0, FALSE, NULL) == NULL && cb_w >= 20);
        BYTE buf_w[64];
        CHECK(p_var_to_prop(&pv_w, 1200, buf_w, &cb_w, 0, FALSE, NULL) == buf_w);
        CHECK(p_prop_len_var(buf_w, cb_w, 1200, 0) == 16u);

        PROPVARIANT pv_g;
        memset(&pv_g, 0, sizeof(pv_g));
        pv_g.vt = VT_CLSID;
        pv_g.puuid = (CLSID *)&G_CLSID_Prop;
        ULONG cb_g = 0;
        CHECK(p_var_to_prop(&pv_g, 1200, NULL, &cb_g, 0, FALSE, NULL) == NULL && cb_g == 20);
        BYTE buf_g[32];
        CHECK(p_var_to_prop(&pv_g, 1200, buf_g, &cb_g, 0, FALSE, NULL) == buf_g);
        CHECK(p_prop_len_var(buf_g, cb_g, 1200, 0) == 16u);

        BYTE blob10[10] = {1, 2, 3, 4, 5, 6, 7, 8, 9, 10};
        PROPVARIANT pv_b;
        memset(&pv_b, 0, sizeof(pv_b));
        pv_b.vt = VT_BLOB;
        pv_b.blob.cbSize = 10;
        pv_b.blob.pBlobData = blob10;
        ULONG cb_b = 0;
        CHECK(p_var_to_prop(&pv_b, 1200, NULL, &cb_b, 0, FALSE, NULL) == NULL && cb_b == 20);
        BYTE buf_b[32];
        CHECK(p_var_to_prop(&pv_b, 1200, buf_b, &cb_b, 0, FALSE, NULL) == buf_b);
        CHECK(p_prop_len_var(buf_b, cb_b, 1200, 0) == 16u);
    }

    // -----------------------------------------------------------------------
    // 4. Ordinals #7 & #11: StgOpenStorageOnHandle & DfGetClass
    // -----------------------------------------------------------------------
    {
        WCHAR df_path[MAX_PATH];
        make_temp_path(df_path, MAX_PATH, L"handle.stg");

        IStorage *stg = NULL;
        CHECK(p_create_df(df_path, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, &stg) == S_OK);
        CHECK(p_write_cls(stg, &G_CLSID_1) == S_OK);
        IStream *stm = NULL;
        CHECK(stg->lpVtbl->CreateStream(
            stg, L"Note", STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, 0, &stm) == S_OK);
        const char note[] = "from-handle";
        ULONG nw = 0;
        CHECK(stm->lpVtbl->Write(stm, note, (ULONG)sizeof(note) - 1, &nw) == S_OK && nw == sizeof(note) - 1);
        stm->lpVtbl->Release(stm);
        CHECK(stg->lpVtbl->Commit(stg, 0) == S_OK);
        stg->lpVtbl->Release(stg);

        HANDLE h = CreateFileW(
            df_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h != INVALID_HANDLE_VALUE);

        // #11 DfGetClass into unaligned CLSID buffer with guard bytes.
        BYTE raw_clsid[sizeof(CLSID) + 4];
        memset(raw_clsid, 0xAB, sizeof(raw_clsid));
        CLSID *unaligned_clsid = (CLSID *)(void *)(raw_clsid + 1);
        CHECK(p_df_get_class(h, unaligned_clsid) == S_OK);
        CHECK(memcmp(raw_clsid + 1, &G_CLSID_1, sizeof(CLSID)) == 0);
        CHECK(raw_clsid[0] == 0xAB && raw_clsid[1 + sizeof(CLSID)] == 0xAB);

        // #7 StgOpenStorageOnHandle into unaligned IStorage* slot.
        BYTE raw_open[sizeof(void *) + 4];
        memset(raw_open, 0xCD, sizeof(raw_open));
        void **unaligned_open = (void **)(void *)(raw_open + 1);
        CHECK(p_open_handle(
            h, STGM_READWRITE | STGM_SHARE_DENY_NONE, NULL, NULL,
            &G_IID_IStorage, unaligned_open) == S_OK);
        CHECK(raw_open[0] == 0xCD && raw_open[1 + sizeof(void *)] == 0xCD);
        IStorage *opened = NULL;
        memcpy(&opened, raw_open + 1, sizeof(opened));
        CHECK(opened != NULL);

        IStream *rstm = NULL;
        CHECK(opened->lpVtbl->OpenStream(
            opened, L"Note", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &rstm) == S_OK);
        char rbuf[32] = {0};
        ULONG nr = 0;
        CHECK(rstm->lpVtbl->Read(rstm, rbuf, sizeof(rbuf), &nr) == S_FALSE && nr == sizeof(note) - 1);
        CHECK(memcmp(rbuf, note, sizeof(note) - 1) == 0);
        rstm->lpVtbl->Release(rstm);

        // Update CLSID via handle-backed IStorage, commit, and verify via #11 DfGetClass.
        CHECK(p_write_cls(opened, &G_CLSID_2) == S_OK);
        CHECK(opened->lpVtbl->Commit(opened, 0) == S_OK);
        opened->lpVtbl->Release(opened);

        CLSID got_cls2;
        memset(&got_cls2, 0, sizeof(got_cls2));
        CHECK(p_df_get_class(h, &got_cls2) == S_OK);
        CHECK(memcmp(&got_cls2, &G_CLSID_2, sizeof(CLSID)) == 0);

        // QI for IID_IPropertySetStorage succeeds; unsupported IID returns E_NOINTERFACE.
        IUnknown *pss = NULL;
        CHECK(p_open_handle(
            h, STGM_READ | STGM_SHARE_DENY_NONE, NULL, NULL,
            &G_IID_IPropertySetStorage, (void **)&pss) == S_OK && pss != NULL);
        pss->lpVtbl->Release(pss);

        void *bogus = (void *)(uintptr_t)0x9999;
        CHECK(p_open_handle(
            h, STGM_READ | STGM_SHARE_DENY_NONE, NULL, NULL,
            &G_IID_Bogus, &bogus) == E_NOINTERFACE && bogus == NULL);

        // Negative cases for #7 and #11.
        CHECK(p_open_handle(h, 0x3, NULL, NULL, &G_IID_IStorage, &bogus) == STG_E_INVALIDFLAG);
        CHECK(p_open_handle(h, STGM_READ, NULL, NULL, NULL, &bogus) == STG_E_INVALIDPOINTER);
        CHECK(p_df_get_class(NULL, &got_cls2) == STG_E_INVALIDHANDLE);
        CHECK(p_df_get_class(INVALID_HANDLE_VALUE, &got_cls2) == STG_E_INVALIDHANDLE);
        CHECK(p_df_get_class(h, NULL) == STG_E_INVALIDPOINTER);
        CloseHandle(h);

        // Non-CFB file returns STG_E_INVALIDHEADER for both #7 and #11.
        WCHAR bad_path[MAX_PATH];
        make_temp_path(bad_path, MAX_PATH, L"notcfb.bin");
        HANDLE hbad = CreateFileW(
            bad_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
            NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(hbad != INVALID_HANDLE_VALUE);
        DWORD bw = 0;
        CHECK(WriteFile(hbad, "not-a-compound-file", 19, &bw, NULL) && bw == 19);
        CHECK(p_df_get_class(hbad, &got_cls2) == STG_E_INVALIDHEADER);
        CHECK(p_open_handle(
            hbad, STGM_READ | STGM_SHARE_DENY_NONE, NULL, NULL,
            &G_IID_IStorage, &bogus) == STG_E_INVALIDHEADER && bogus == NULL);
        CloseHandle(hbad);
        DeleteFileW(bad_path);
        DeleteFileW(df_path);
    }

    // -----------------------------------------------------------------------
    // 5. Ordinal #8: StgPropVariantChangeType (5-argument ABI)
    // -----------------------------------------------------------------------
    {
        PROPVARIANT src, dst;
        memset(&src, 0, sizeof(src));
        memset(&dst, 0, sizeof(dst));
        src.vt = VT_I4;
        src.lVal = -1234;

        // OleAut pair: VT_I4 -> VT_BSTR via 5-arg ABI (lcid = 0x0409, wFlags = 0).
        CHECK(p_pv_change(&dst, &src, 0x0409, 0, VT_BSTR) == S_OK);
        CHECK(dst.vt == VT_BSTR && dst.bstrVal && wcscmp(dst.bstrVal, L"-1234") == 0);

        // In-place conversion: VT_BSTR -> VT_LPWSTR.
        CHECK(p_pv_change(&dst, &dst, 0x0409, 0, VT_LPWSTR) == S_OK);
        CHECK(dst.vt == VT_LPWSTR && dst.pwszVal && wcscmp(dst.pwszVal, L"-1234") == 0);

        // Unaligned destination: VT_LPWSTR -> VT_I8.
        BYTE raw_i8[sizeof(PROPVARIANT) + 4];
        memset(raw_i8, 0x77, sizeof(raw_i8));
        PROPVARIANT *unaligned_i8 = (PROPVARIANT *)(void *)(raw_i8 + 1);
        CHECK(p_pv_change(unaligned_i8, &dst, 0x0409, 0, VT_I8) == S_OK);
        CHECK(raw_i8[0] == 0x77 && raw_i8[1 + sizeof(PROPVARIANT)] == 0x77);
        PROPVARIANT got_i8;
        memcpy(&got_i8, raw_i8 + 1, sizeof(got_i8));
        CHECK(got_i8.vt == VT_I8 && got_i8.hVal.QuadPart == -1234);
        CHECK(p_pv_clear(&dst) == S_OK);

        // VT_CLSID -> VT_LPWSTR, and unsupported VT_CLSID -> VT_I4 returns DISP_E_TYPEMISMATCH.
        PROPVARIANT pv_cls, pv_str;
        memset(&pv_cls, 0, sizeof(pv_cls));
        memset(&pv_str, 0, sizeof(pv_str));
        pv_cls.vt = VT_CLSID;
        pv_cls.puuid = (CLSID *)&G_CLSID_Prop;
        CHECK(p_pv_change(&pv_str, &pv_cls, 0, 0, VT_LPWSTR) == S_OK);
        CHECK(pv_str.vt == VT_LPWSTR && pv_str.pwszVal &&
              wcscmp(pv_str.pwszVal, L"{11223344-5566-7788-99AA-BBCCDDEEFF00}") == 0);
        CHECK(p_pv_clear(&pv_str) == S_OK);
        CHECK(p_pv_change(&pv_str, &pv_cls, 0, 0, VT_I4) == DISP_E_TYPEMISMATCH);

        // VT_BYREF | VT_I4 -> VT_I8.
        LONG ref_val = 9001;
        LONG *p_ref_val = &ref_val;
        PROPVARIANT pv_ref;
        memset(&pv_ref, 0, sizeof(pv_ref));
        pv_ref.vt = VT_BYREF | VT_I4;
        memcpy((BYTE *)&pv_ref + 8, &p_ref_val, sizeof(p_ref_val));
        memset(&dst, 0, sizeof(dst));
        CHECK(p_pv_change(&dst, &pv_ref, 0, 0, VT_I8) == S_OK);
        CHECK(dst.vt == VT_I8 && dst.hVal.QuadPart == 9001);

        // VT_BLOB -> VT_ARRAY | VT_UI1.
        BYTE blob[3] = {0x10, 0x20, 0x30};
        PROPVARIANT pv_blob, pv_arr;
        memset(&pv_blob, 0, sizeof(pv_blob));
        memset(&pv_arr, 0, sizeof(pv_arr));
        pv_blob.vt = VT_BLOB;
        pv_blob.blob.cbSize = 3;
        pv_blob.blob.pBlobData = blob;
        CHECK(p_pv_change(&pv_arr, &pv_blob, 0, 0, VT_ARRAY | VT_UI1) == S_OK);
        CHECK(pv_arr.vt == (VT_ARRAY | VT_UI1) && pv_arr.parray != NULL);
        void *sa_data = NULL;
        CHECK(p_sa_access(pv_arr.parray, &sa_data) == S_OK && sa_data != NULL);
        CHECK(memcmp(sa_data, blob, 3) == 0);
        CHECK(p_sa_unaccess(pv_arr.parray) == S_OK);
        CHECK(p_pv_clear(&pv_arr) == S_OK);

        // Negative cases.
        CHECK(p_pv_change(NULL, &src, 0, 0, VT_I4) == E_INVALIDARG);
        CHECK(p_pv_change(&dst, NULL, 0, 0, VT_I4) == E_INVALIDARG);
        CHECK(p_pv_change(&dst, &pv_cls, 0, 0, VT_BYREF | VT_I4) == DISP_E_TYPEMISMATCH);
    }

    // -----------------------------------------------------------------------
    // 6. Ordinal #12: GetDocumentBitStg (retail bit 0x02 + reentrant callback)
    // -----------------------------------------------------------------------
    {
        CHECK(p_get_doc_bit(NULL) == E_INVALIDARG);

        ILockBytes *lb = NULL;
        CHECK(p_create_ilb(NULL, TRUE, &lb) == S_OK);
        IStorage *stg = NULL;
        CHECK(p_create_dflb(lb, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, &stg) == S_OK);

        // Absent \x01Ole stream -> STG_E_FILENOTFOUND.
        CHECK(p_get_doc_bit(stg) == STG_E_FILENOTFOUND);

        // Write \x01Ole with bit 0x04 only (convert bit set, document bit 0x02 clear) -> S_FALSE.
        const WCHAR ole_name[5] = {1, L'O', L'l', L'e', 0};
        IStream *stm = NULL;
        CHECK(stg->lpVtbl->CreateStream(
            stg, ole_name, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, 0, &stm) == S_OK);
        DWORD hdr[2] = {0x02000001u, 0x00000004u};
        ULONG nw = 0;
        CHECK(stm->lpVtbl->Write(stm, hdr, sizeof(hdr), &nw) == S_OK && nw == sizeof(hdr));
        stm->lpVtbl->Release(stm);
        CHECK(p_get_doc_bit(stg) == S_FALSE);
        CHECK(p_get_conv(stg) == S_OK);

        // Set bit 0x02 (OBJFLAGS_DOCUMENT) -> S_OK.
        CHECK(stg->lpVtbl->CreateStream(
            stg, ole_name, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, 0, &stm) == S_OK);
        hdr[1] = 0x00000006u;
        CHECK(stm->lpVtbl->Write(stm, hdr, sizeof(hdr), &nw) == S_OK && nw == sizeof(hdr));
        stm->lpVtbl->Release(stm);
        CHECK(p_get_doc_bit(stg) == S_OK);
        CHECK(p_get_conv(stg) == S_OK);

        // Truncated \x01Ole stream (< 8 bytes) -> STG_E_READFAULT.
        CHECK(stg->lpVtbl->CreateStream(
            stg, ole_name, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, 0, 0, &stm) == S_OK);
        CHECK(stm->lpVtbl->Write(stm, hdr, 6, &nw) == S_OK && nw == 6);
        stm->lpVtbl->Release(stm);
        CHECK(p_get_doc_bit(stg) == STG_E_READFAULT);

        stg->lpVtbl->Release(stg);
        lb->lpVtbl->Release(lb);

        // Reentrant custom guest IStorage + IStream callback.
        GuestOleStream gstm;
        memset(&gstm, 0, sizeof(gstm));
        gstm.lpVtbl = &g_guest_stm_vtbl;
        gstm.refs = 1;
        gstm.len = 8;
        DWORD ghdr[2] = {0x02000001u, 0x00000002u};
        memcpy(gstm.data, ghdr, 8);

        GuestOleStorage gstg;
        memset(&gstg, 0, sizeof(gstg));
        gstg.lpVtbl = &g_guest_stg_vtbl;
        gstg.refs = 1;
        gstg.stream = &gstm;

        CHECK(p_get_doc_bit((IStorage *)&gstg) == S_OK);
        CHECK(gstg.open_calls == 1u && gstg.saw_ole_name);
        CHECK(gstm.seek_calls == 1u && gstm.read_calls == 1u && gstm.refs == 1);

        // Flip bit 0x02 off in guest stream -> S_FALSE.
        ghdr[1] = 0x00000008u;
        memcpy(gstm.data, ghdr, 8);
        CHECK(p_get_doc_bit((IStorage *)&gstg) == S_FALSE);
        CHECK(gstg.open_calls == 2u && gstm.refs == 1);
    }

    puts("PASS zero_coml2_retail");
    return 0;
}
