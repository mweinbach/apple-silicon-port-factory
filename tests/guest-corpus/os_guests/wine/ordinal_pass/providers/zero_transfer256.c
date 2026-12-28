// Dynamic Win64 guest test for windows.storage.dll ordinal-only export:
//   - #928 SHCreateTransferFallback(IShellItem *psi, REFIID riid, void **ppv)
//
// Exercises:
//   - Ordinal-only lookup on windows.storage.dll (#928 present, named absent)
//   - Private two-slot COM identity: offset 0 (ITransferSource / canonical IUnknown)
//     and offset +8 (ITransferDestination), shared refcount, E_NOINTERFACE
//   - Real structured storage IStorage (ole32 CreateILockBytesOnHGlobal +
//     StgCreateDocfileOnILockBytes): RemoveItem destroys stream & substorage via
//     BindToHandler(NULL, BHID_Storage, IID_IStorage) -> GetDisplayName(0x80018001)
//     -> DestroyElement -> Commit(0), preserves sibling stream data, and propagates
//     STG_E_FILENOTFOUND on duplicate removal
//   - All unsupported ITransferSource & ITransferDestination operations return
//     explicit E_NOTIMPL (zero success no-ops) and zero/validate out-parameters
//   - Negative & adversarial cases: NULL/invalid pointers, unaligned pointers with
//     canaries, riid == ppv output aliasing, input/header overlap rejection, 0x4000
//     PAGE_NOACCESS / PAGE_READONLY guard straddling, post-AddRef VirtualProtect
//     rollback, bad/overlong GetDisplayName strings, DestroyElement/Commit error
//     propagation, mid-call IStorage vtable tampering, CTransferFallback header
//     tampering, reentrant Release (last ref dropped mid-call), and recursive
//     RemoveItem depth cap.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                 0x4000u
#define SIGDN_PARENTRELATIVEPARSING 0x80018001u
#define STGM_CREATE_RW_EXCL         0x00001012u
#define STGM_RW_EXCL                0x00000012u

#ifndef S_OK
#define S_OK ((HRESULT)0L)
#endif
#ifndef E_NOTIMPL
#define E_NOTIMPL ((HRESULT)0x80004001L)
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

#define HR_FILENAME_EXCED_RANGE ((HRESULT)0x800700CEL)
#define HR_STG_E_FILENOTFOUND   ((HRESULT)0x80030002L)
#define HR_STG_E_MEDIUMFULL     ((HRESULT)0x80030070L)

typedef HRESULT (WINAPI *pfn_sh_create_transfer_fallback)(
    void *psi, const GUID *riid, void **ppv);
typedef void *  (WINAPI *pfn_co_task_alloc)(size_t cb);
typedef void    (WINAPI *pfn_co_task_free)(void *pv);
typedef HRESULT (WINAPI *pfn_create_ilockbytes)(HGLOBAL hGlobal, BOOL fDeleteOnRelease, void **pplkbyt);
typedef HRESULT (WINAPI *pfn_stg_create_docfile_on_ilockbytes)(
    void *plkbyt, DWORD grfMode, DWORD reserved, void **ppstgOpen);

typedef HRESULT (WINAPI *pfn_com_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *pfn_com_addref)(void *);
typedef ULONG   (WINAPI *pfn_com_release)(void *);

// ITransferSource slots
typedef HRESULT (WINAPI *pfn_ts_advise)(void *, void *, DWORD *);
typedef HRESULT (WINAPI *pfn_ts_unadvise)(void *, DWORD);
typedef HRESULT (WINAPI *pfn_ts_set_props)(void *, void *);
typedef HRESULT (WINAPI *pfn_ts_open_item)(void *, void *, DWORD, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_ts_move_item)(void *, void *, void *, LPCWSTR, DWORD, void **);
typedef HRESULT (WINAPI *pfn_ts_recycle_item)(void *, void *, void *, DWORD, void **);
typedef HRESULT (WINAPI *pfn_ts_remove_item)(void *, void *, DWORD);
typedef HRESULT (WINAPI *pfn_ts_rename_item)(void *, void *, LPCWSTR, DWORD, void **);
typedef HRESULT (WINAPI *pfn_ts_link_item)(void *, void *, void *, LPCWSTR, DWORD, void **);
typedef HRESULT (WINAPI *pfn_ts_apply_props)(void *, void *, void **);
typedef HRESULT (WINAPI *pfn_ts_get_def_name)(void *, void *, void *, LPWSTR *);
typedef HRESULT (WINAPI *pfn_ts_folder)(void *, void *);

// ITransferDestination slots
typedef HRESULT (WINAPI *pfn_td_create_item)(
    void *, LPCWSTR, DWORD, uint64_t, DWORD,
    const GUID *, void **, const GUID *, void **);

// IStorage / IStream slots
typedef HRESULT (WINAPI *pfn_stg_create_stream)(void *, LPCWSTR, DWORD, DWORD, DWORD, void **);
typedef HRESULT (WINAPI *pfn_stg_open_stream)(void *, LPCWSTR, void *, DWORD, DWORD, void **);
typedef HRESULT (WINAPI *pfn_stg_create_storage)(void *, LPCWSTR, DWORD, DWORD, DWORD, void **);
typedef HRESULT (WINAPI *pfn_stg_open_storage)(void *, LPCWSTR, void *, DWORD, void *, DWORD, void **);
typedef HRESULT (WINAPI *pfn_stg_commit)(void *, DWORD);
typedef HRESULT (WINAPI *pfn_stm_read)(void *, void *, ULONG, ULONG *);
typedef HRESULT (WINAPI *pfn_stm_write)(void *, const void *, ULONG, ULONG *);

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_istream = {
    0x0000000Cu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_istorage = {
    0x0000000Bu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_bhid_storage = {
    0x3981E227u, 0xF559u, 0x11D3u, {0x8E, 0x3A, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5}};
static const GUID k_iid_itransfer_source = {
    0x00ADB003u, 0xBDE9u, 0x45C6u, {0x8E, 0x29, 0xD0, 0x9F, 0x93, 0x53, 0xE1, 0x08}};
static const GUID k_iid_itransfer_dest = {
    0x48ADDD32u, 0x3CA5u, 0x4124u, {0xAB, 0xE3, 0xB5, 0xA7, 0x25, 0x31, 0xB2, 0x07}};

static pfn_co_task_alloc g_co_alloc = NULL;
static pfn_co_task_free  g_co_free = NULL;
static DWORD g_non_exec_data = 0xDEADBEEFu;

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static HRESULT com_qi(void *obj, const GUID *iid, void **out) {
    void **vt = *(void ***)obj;
    return ((pfn_com_qi)vt[0])(obj, iid, out);
}

static ULONG com_addref(void *obj) {
    void **vt = *(void ***)obj;
    return ((pfn_com_addref)vt[1])(obj);
}

static ULONG com_release(void *obj) {
    void **vt = *(void ***)obj;
    return ((pfn_com_release)vt[2])(obj);
}

static HRESULT ts_remove_item(void *src, void *item, DWORD flags) {
    void **vt = *(void ***)src;
    return ((pfn_ts_remove_item)vt[9])(src, item, flags);
}

static WCHAR *alloc_wide_copy(const WCHAR *src) {
    size_t n = 0;
    while (src[n] != 0) n++;
    WCHAR *buf = (WCHAR *)g_co_alloc((n + 1u) * sizeof(WCHAR));
    if (!buf) return NULL;
    memcpy(buf, src, (n + 1u) * sizeof(WCHAR));
    return buf;
}

// ---------------------------------------------------------------------------
// Guest IShellItem (6 slots: QI, AddRef, Release, BindToHandler, GetParent, GetDisplayName)
// ---------------------------------------------------------------------------

typedef struct guest_shell_item {
    void **vtbl;
    LONG refs;
    void *storage;
    HRESULT bind_hr;
    int bind_calls;
    void *last_pbc;
    GUID last_bhid;
    GUID last_riid;
    const WCHAR *display_name;
    WCHAR *display_raw_override;
    HRESULT display_hr;
    int display_calls;
    DWORD last_sigdn;
    void *protect_noaccess_on_addref;
    int protect_ok;
    void *reentrant_release_on_bind;
    void *reentrant_remove_target;
    void *reentrant_remove_source;
    int reentrant_depth;
    HRESULT reentrant_last_hr;
} guest_shell_item;

static HRESULT WINAPI gsi_qi(void *this_, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_POINTER;
    if (guid_eq(riid, &k_iid_iunknown)) {
        guest_shell_item *self = (guest_shell_item *)this_;
        self->refs++;
        *ppv = this_;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gsi_addref(void *this_) {
    guest_shell_item *self = (guest_shell_item *)this_;
    if (self->protect_noaccess_on_addref) {
        DWORD old = 0;
        self->protect_ok = (VirtualProtect(
            self->protect_noaccess_on_addref, PAGE_STRIDE, PAGE_NOACCESS, &old) != 0);
    }
    return (ULONG)(++self->refs);
}

static ULONG WINAPI gsi_release(void *this_) {
    guest_shell_item *self = (guest_shell_item *)this_;
    if (self->refs > 0) self->refs--;
    return (ULONG)self->refs;
}

static HRESULT WINAPI gsi_bind_to_handler(
    void *this_, void *pbc, const GUID *bhid, const GUID *riid, void **ppv) {
    guest_shell_item *self = (guest_shell_item *)this_;
    self->bind_calls++;
    self->last_pbc = pbc;
    if (bhid) self->last_bhid = *bhid;
    if (riid) self->last_riid = *riid;
    if (ppv) *ppv = NULL;

    if (self->reentrant_release_on_bind) {
        void *target = self->reentrant_release_on_bind;
        self->reentrant_release_on_bind = NULL;
        com_release(target);
    }
    if (self->reentrant_remove_target) {
        self->reentrant_depth++;
        HRESULT hr = ts_remove_item(self->reentrant_remove_target, self->reentrant_remove_source, 0);
        self->reentrant_last_hr = hr;
        return hr;
    }
    if (self->bind_hr < 0) return self->bind_hr;
    if (!guid_eq(bhid, &k_bhid_storage) || !guid_eq(riid, &k_iid_istorage)) {
        return E_NOINTERFACE;
    }
    if (self->storage && ppv) {
        com_addref(self->storage);
        *ppv = self->storage;
    }
    return S_OK;
}

static HRESULT WINAPI gsi_get_parent(void *this_, void **ppv) {
    (void)this_;
    if (ppv) *ppv = NULL;
    return E_NOTIMPL;
}

static HRESULT WINAPI gsi_get_display_name(void *this_, DWORD sigdn, LPWSTR *ppsz) {
    guest_shell_item *self = (guest_shell_item *)this_;
    self->display_calls++;
    self->last_sigdn = sigdn;
    if (!ppsz) return E_POINTER;
    *ppsz = NULL;
    if (self->display_hr < 0) return self->display_hr;
    if (self->display_raw_override) {
        *ppsz = self->display_raw_override;
        return S_OK;
    }
    if (!self->display_name) return E_FAIL;
    *ppsz = alloc_wide_copy(self->display_name);
    return *ppsz ? S_OK : ((HRESULT)0x8007000EL);
}

static void *g_gsi_vtbl[6] = {
    (void *)gsi_qi,
    (void *)gsi_addref,
    (void *)gsi_release,
    (void *)gsi_bind_to_handler,
    (void *)gsi_get_parent,
    (void *)gsi_get_display_name,
};

static void init_gsi(guest_shell_item *item, void *storage, const WCHAR *name) {
    memset(item, 0, sizeof(*item));
    item->vtbl = g_gsi_vtbl;
    item->refs = 1;
    item->storage = storage;
    item->bind_hr = S_OK;
    item->display_name = name;
    item->display_hr = name ? S_OK : E_NOTIMPL;
}

// ---------------------------------------------------------------------------
// Custom guest IStorage (18 slots) for adversarial tampering/error/reentry tests
// ---------------------------------------------------------------------------

typedef struct guest_storage {
    void **vtbl;
    void *tampered_vtbl[18];
    LONG refs;
    int destroy_calls;
    int commit_calls;
    DWORD last_commit_flags;
    WCHAR last_destroyed[64];
    HRESULT destroy_hr;
    HRESULT commit_hr;
    int tamper_commit_on_destroy;
    void *reentrant_release_on_destroy;
} guest_storage;

static HRESULT WINAPI gstg_qi(void *this_, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (riid && (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_istorage))) {
        guest_storage *self = (guest_storage *)this_;
        self->refs++;
        *ppv = this_;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gstg_addref(void *this_) {
    guest_storage *self = (guest_storage *)this_;
    return (ULONG)(++self->refs);
}

static ULONG WINAPI gstg_release(void *this_) {
    guest_storage *self = (guest_storage *)this_;
    if (self->refs > 0) self->refs--;
    return (ULONG)self->refs;
}

static HRESULT WINAPI gstg_unimpl(void *this_) {
    (void)this_;
    return E_NOTIMPL;
}

static HRESULT WINAPI gstg_commit(void *this_, DWORD flags) {
    guest_storage *self = (guest_storage *)this_;
    self->commit_calls++;
    self->last_commit_flags = flags;
    return self->commit_hr;
}

static HRESULT WINAPI gstg_destroy_element(void *this_, LPCWSTR pwcsName) {
    guest_storage *self = (guest_storage *)this_;
    self->destroy_calls++;
    memset(self->last_destroyed, 0, sizeof(self->last_destroyed));
    if (pwcsName) {
        size_t i = 0;
        while (i < 63u && pwcsName[i] != 0) {
            self->last_destroyed[i] = pwcsName[i];
            i++;
        }
    }
    if (self->reentrant_release_on_destroy) {
        void *target = self->reentrant_release_on_destroy;
        self->reentrant_release_on_destroy = NULL;
        com_release(target);
    }
    if (self->tamper_commit_on_destroy) {
        self->tampered_vtbl[9] = (void *)&g_non_exec_data;
        self->vtbl = self->tampered_vtbl;
    }
    return self->destroy_hr;
}

static void *g_gstg_vtbl[18] = {
    (void *)gstg_qi,
    (void *)gstg_addref,
    (void *)gstg_release,
    (void *)gstg_unimpl,          // 3 CreateStream
    (void *)gstg_unimpl,          // 4 OpenStream
    (void *)gstg_unimpl,          // 5 CreateStorage
    (void *)gstg_unimpl,          // 6 OpenStorage
    (void *)gstg_unimpl,          // 7 CopyTo
    (void *)gstg_unimpl,          // 8 MoveElementTo
    (void *)gstg_commit,          // 9 Commit
    (void *)gstg_unimpl,          // 10 Revert
    (void *)gstg_unimpl,          // 11 EnumElements
    (void *)gstg_destroy_element, // 12 DestroyElement
    (void *)gstg_unimpl,          // 13 RenameElement
    (void *)gstg_unimpl,          // 14 SetElementTimes
    (void *)gstg_unimpl,          // 15 SetClass
    (void *)gstg_unimpl,          // 16 SetStateBits
    (void *)gstg_unimpl,          // 17 Stat
};

static void init_gstg(guest_storage *s) {
    memset(s, 0, sizeof(*s));
    memcpy(s->tampered_vtbl, g_gstg_vtbl, sizeof(g_gstg_vtbl));
    s->vtbl = g_gstg_vtbl;
    s->refs = 1;
    s->last_commit_flags = 0xFFFFFFFFu;
    s->destroy_hr = S_OK;
    s->commit_hr = S_OK;
}

static int wstr_eq(const WCHAR *a, const WCHAR *b) {
    size_t i = 0;
    while (a[i] != 0 && b[i] != 0) {
        if (a[i] != b[i]) return 0;
        i++;
    }
    return a[i] == b[i];
}

int main(void) {
    HMODULE ws = LoadLibraryA("windows.storage.dll");
    CHECK(ws != NULL);
    HMODULE ole32 = LoadLibraryA("ole32.dll");
    CHECK(ole32 != NULL);

    // 1. Ordinal-only export #928 present; named export must be absent.
    pfn_sh_create_transfer_fallback pCreateFallback =
        (pfn_sh_create_transfer_fallback)(void *)GetProcAddress(ws, (LPCSTR)(ULONG_PTR)928);
    CHECK(pCreateFallback != NULL);
    CHECK(GetProcAddress(ws, "SHCreateTransferFallback") == NULL);

    g_co_alloc = (pfn_co_task_alloc)(void *)GetProcAddress(ole32, "CoTaskMemAlloc");
    g_co_free  = (pfn_co_task_free)(void *)GetProcAddress(ole32, "CoTaskMemFree");
    pfn_create_ilockbytes pCreateILockBytes =
        (pfn_create_ilockbytes)(void *)GetProcAddress(ole32, "CreateILockBytesOnHGlobal");
    pfn_stg_create_docfile_on_ilockbytes pStgCreateDocfile =
        (pfn_stg_create_docfile_on_ilockbytes)(void *)GetProcAddress(ole32, "StgCreateDocfileOnILockBytes");
    CHECK(g_co_alloc && g_co_free && pCreateILockBytes && pStgCreateDocfile);

    // 2. Real structured storage IStorage via ole32.
    void *lock_bytes = NULL;
    void *real_stg = NULL;
    CHECK(pCreateILockBytes(NULL, TRUE, &lock_bytes) == S_OK);
    CHECK(lock_bytes != NULL);
    CHECK(pStgCreateDocfile(lock_bytes, STGM_CREATE_RW_EXCL, 0, &real_stg) == S_OK);
    CHECK(real_stg != NULL);

    void **stg_vt = *(void ***)real_stg;
    pfn_stg_create_stream  stg_create_stream  = (pfn_stg_create_stream)stg_vt[3];
    pfn_stg_open_stream    stg_open_stream    = (pfn_stg_open_stream)stg_vt[4];
    pfn_stg_create_storage stg_create_storage = (pfn_stg_create_storage)stg_vt[5];
    pfn_stg_open_storage   stg_open_storage   = (pfn_stg_open_storage)stg_vt[6];
    pfn_stg_commit         stg_commit         = (pfn_stg_commit)stg_vt[9];

    // Populate streams "Alpha" and "Beta", plus substorage "SubBox" containing "Inner".
    void *stm_a = NULL, *stm_b = NULL, *sub_stg = NULL, *stm_inner = NULL;
    CHECK(stg_create_stream(real_stg, L"Alpha", STGM_CREATE_RW_EXCL, 0, 0, &stm_a) == S_OK);
    CHECK(stg_create_stream(real_stg, L"Beta", STGM_CREATE_RW_EXCL, 0, 0, &stm_b) == S_OK);
    CHECK(stg_create_storage(real_stg, L"SubBox", STGM_CREATE_RW_EXCL, 0, 0, &sub_stg) == S_OK);
    {
        static const char kAlpha[] = "alpha-payload";
        static const char kBeta[]  = "beta-keep-me!";
        ULONG written = 0;
        void **vta = *(void ***)stm_a;
        void **vtb = *(void ***)stm_b;
        CHECK(((pfn_stm_write)vta[4])(stm_a, kAlpha, (ULONG)(sizeof(kAlpha) - 1u), &written) == S_OK);
        CHECK(written == (ULONG)(sizeof(kAlpha) - 1u));
        written = 0;
        CHECK(((pfn_stm_write)vtb[4])(stm_b, kBeta, (ULONG)(sizeof(kBeta) - 1u), &written) == S_OK);
        CHECK(written == (ULONG)(sizeof(kBeta) - 1u));

        void **vtsub = *(void ***)sub_stg;
        CHECK(((pfn_stg_create_stream)vtsub[3])(
            sub_stg, L"Inner", STGM_CREATE_RW_EXCL, 0, 0, &stm_inner) == S_OK);
        com_release(stm_inner);
        CHECK(((pfn_stg_commit)vtsub[9])(sub_stg, 0) == S_OK);
    }
    com_release(stm_a);
    com_release(stm_b);
    com_release(sub_stg);
    CHECK(stg_commit(real_stg, 0) == S_OK);

    guest_shell_item real_folder, item_alpha, item_subbox;
    init_gsi(&real_folder, real_stg, NULL);
    init_gsi(&item_alpha, NULL, L"Alpha");
    init_gsi(&item_subbox, NULL, L"SubBox");

    // 3. Create CTransferFallback and verify 2-slot COM identity & refcounting.
    void *src = NULL;
    CHECK(pCreateFallback(&real_folder, &k_iid_itransfer_source, &src) == S_OK);
    CHECK(src != NULL);
    CHECK(real_folder.refs == 2);

    void *dst = NULL;
    CHECK(com_qi(src, &k_iid_itransfer_dest, &dst) == S_OK);
    CHECK(dst != NULL);
    CHECK((uintptr_t)dst == (uintptr_t)src + sizeof(void *));

    void *unk1 = NULL, *unk2 = NULL, *src2 = NULL;
    CHECK(com_qi(src, &k_iid_iunknown, &unk1) == S_OK);
    CHECK(com_qi(dst, &k_iid_iunknown, &unk2) == S_OK);
    CHECK(com_qi(dst, &k_iid_itransfer_source, &src2) == S_OK);
    CHECK(unk1 == src && unk2 == src && src2 == src);

    void *bad_iface = (void *)(uintptr_t)0x12345678u;
    CHECK(com_qi(dst, &k_iid_istream, &bad_iface) == E_NOINTERFACE);
    CHECK(bad_iface == NULL);

    CHECK(com_release(src2) == 4u);
    CHECK(com_release(unk2) == 3u);
    CHECK(com_release(unk1) == 2u);

    // 4. Genuine RemoveItem against real structured storage.
    CHECK(ts_remove_item(src, &item_alpha, 0) == S_OK);
    CHECK(real_folder.bind_calls == 1);
    CHECK(real_folder.last_pbc == NULL);
    CHECK(guid_eq(&real_folder.last_bhid, &k_bhid_storage));
    CHECK(guid_eq(&real_folder.last_riid, &k_iid_istorage));
    CHECK(item_alpha.display_calls == 1);
    CHECK(item_alpha.last_sigdn == SIGDN_PARENTRELATIVEPARSING);

    // "Alpha" must be gone, while "Beta" still opens with exact payload.
    void *probe = NULL;
    CHECK(stg_open_stream(real_stg, L"Alpha", NULL, STGM_RW_EXCL, 0, &probe) == HR_STG_E_FILENOTFOUND);
    CHECK(probe == NULL);
    CHECK(stg_open_stream(real_stg, L"Beta", NULL, STGM_RW_EXCL, 0, &probe) == S_OK);
    CHECK(probe != NULL);
    {
        char buf[sizeof("beta-keep-me!") - 1];
        ULONG got = 0;
        memset(buf, 0, sizeof(buf));
        void **vtp = *(void ***)probe;
        CHECK(((pfn_stm_read)vtp[3])(probe, buf, sizeof(buf), &got) == S_OK);
        CHECK(got == 13u);
        CHECK(memcmp(buf, "beta-keep-me!", 13u) == 0);
        CHECK(((pfn_stm_read)vtp[3])(probe, buf, 1, &got) == S_FALSE && got == 0);
    }
    com_release(probe);

    // Substorage "SubBox" also destroyed cleanly by RemoveItem.
    CHECK(ts_remove_item(src, &item_subbox, 0) == S_OK);
    probe = NULL;
    CHECK(stg_open_storage(real_stg, L"SubBox", NULL, STGM_RW_EXCL, NULL, 0, &probe) == HR_STG_E_FILENOTFOUND);

    // Duplicate RemoveItem propagates STG_E_FILENOTFOUND.
    CHECK(ts_remove_item(src, &item_alpha, 0) == HR_STG_E_FILENOTFOUND);

    // 5. All unsupported operations return explicit E_NOTIMPL (no success no-ops)
    //    and zero/validate out-parameters.
    void **src_vt = *(void ***)src;
    void **dst_vt = *(void ***)dst;

    DWORD cookie = 0xCAFEBABEu;
    CHECK(((pfn_ts_advise)src_vt[3])(src, NULL, &cookie) == E_NOTIMPL);
    CHECK(cookie == 0u);
    CHECK(((pfn_ts_advise)src_vt[3])(src, NULL, NULL) == E_POINTER);
    CHECK(((pfn_ts_unadvise)src_vt[4])(src, 1u) == E_NOTIMPL);
    CHECK(((pfn_ts_set_props)src_vt[5])(src, NULL) == E_NOTIMPL);

    void *out_p = (void *)(uintptr_t)0xAAAABBBBu;
    CHECK(((pfn_ts_open_item)src_vt[6])(src, &item_alpha, 0, &k_iid_istream, &out_p) == E_NOTIMPL);
    CHECK(out_p == NULL);
    CHECK(((pfn_ts_open_item)src_vt[6])(src, &item_alpha, 0, &k_iid_istream, NULL) == E_POINTER);

    out_p = (void *)(uintptr_t)0xAAAABBBBu;
    CHECK(((pfn_ts_move_item)src_vt[7])(src, &item_alpha, &real_folder, L"Dst", 0, &out_p) == E_NOTIMPL);
    CHECK(out_p == NULL);

    out_p = (void *)(uintptr_t)0xAAAABBBBu;
    CHECK(((pfn_ts_recycle_item)src_vt[8])(src, &item_alpha, &real_folder, 0, &out_p) == E_NOTIMPL);
    CHECK(out_p == NULL);

    out_p = (void *)(uintptr_t)0xAAAABBBBu;
    CHECK(((pfn_ts_rename_item)src_vt[10])(src, &item_alpha, L"NewName", 0, &out_p) == E_NOTIMPL);
    CHECK(out_p == NULL);

    out_p = (void *)(uintptr_t)0xAAAABBBBu;
    CHECK(((pfn_ts_link_item)src_vt[11])(src, &item_alpha, &real_folder, L"Link", 0, &out_p) == E_NOTIMPL);
    CHECK(out_p == NULL);

    out_p = (void *)(uintptr_t)0xAAAABBBBu;
    CHECK(((pfn_ts_apply_props)src_vt[12])(src, &item_alpha, &out_p) == E_NOTIMPL);
    CHECK(out_p == NULL);

    LPWSTR out_name = (LPWSTR)(uintptr_t)0xAAAABBBBu;
    CHECK(((pfn_ts_get_def_name)src_vt[13])(src, &item_alpha, &real_folder, &out_name) == E_NOTIMPL);
    CHECK(out_name == NULL);

    CHECK(((pfn_ts_folder)src_vt[14])(src, &real_folder) == E_NOTIMPL);
    CHECK(((pfn_ts_folder)src_vt[15])(src, &real_folder) == E_NOTIMPL);

    // ITransferDestination unsupported methods
    cookie = 0xBEEFFACEu;
    CHECK(((pfn_ts_advise)dst_vt[3])(dst, NULL, &cookie) == E_NOTIMPL);
    CHECK(cookie == 0u);
    CHECK(((pfn_ts_advise)dst_vt[3])(dst, NULL, NULL) == E_POINTER);
    CHECK(((pfn_ts_unadvise)dst_vt[4])(dst, 1u) == E_NOTIMPL);

    void *item_out = (void *)(uintptr_t)0x1111u;
    void *res_out  = (void *)(uintptr_t)0x2222u;
    CHECK(((pfn_td_create_item)dst_vt[5])(
        dst, L"New", 0, 0, 0, &k_iid_iunknown, &item_out, &k_iid_iunknown, &item_out) == E_POINTER);
    CHECK(((pfn_td_create_item)dst_vt[5])(
        dst, L"New", 0, 0, 0, &k_iid_iunknown, &item_out, &k_iid_iunknown, NULL) == E_POINTER);
    CHECK(item_out == NULL);
    item_out = (void *)(uintptr_t)0x1111u;
    CHECK(((pfn_td_create_item)dst_vt[5])(
        dst, L"New", 0, 0, 0, &k_iid_iunknown, &item_out, &k_iid_iunknown, &res_out) == E_NOTIMPL);
    CHECK(item_out == NULL && res_out == NULL);

    // Output overlapping live CTransferFallback two-slot header rejected.
    CHECK(com_qi(src, &k_iid_iunknown, (void **)src) == E_POINTER);
    CHECK(com_qi(dst, &k_iid_iunknown, (void **)dst) == E_POINTER);

    CHECK(com_release(dst) == 1u);
    CHECK(com_release(src) == 0u);
    CHECK(real_folder.refs == 1);

    com_release(real_stg);
    com_release(lock_bytes);

    // 6. Negative inputs, unaligned buffers, riid == ppv aliasing, and 0x4000 page guards.
    guest_storage mock_stg;
    guest_shell_item mock_folder, mock_child;
    init_gstg(&mock_stg);
    init_gsi(&mock_folder, &mock_stg, NULL);
    init_gsi(&mock_child, NULL, L"ElementX");

    void *out = (void *)(uintptr_t)0x5555u;
    CHECK(pCreateFallback(NULL, &k_iid_itransfer_source, &out) == E_INVALIDARG);
    CHECK(out == NULL);
    out = (void *)(uintptr_t)0x5555u;
    CHECK(pCreateFallback(&mock_folder, NULL, &out) == E_POINTER);
    CHECK(out == NULL);
    CHECK(pCreateFallback(&mock_folder, &k_iid_itransfer_source, NULL) == E_POINTER);
    out = (void *)(uintptr_t)0x5555u;
    CHECK(pCreateFallback(&mock_folder, &k_iid_istream, &out) == E_NOINTERFACE);
    CHECK(out == NULL);
    CHECK(mock_folder.refs == 1);

    // ppv overlapping psi header rejected without corrupting psi->vtbl.
    void **saved_folder_vtbl = mock_folder.vtbl;
    CHECK(pCreateFallback(&mock_folder, &k_iid_itransfer_source, (void **)&mock_folder) == E_POINTER);
    CHECK(mock_folder.vtbl == saved_folder_vtbl);

    // Unaligned riid (+3) + unaligned ppv (+1) with surrounding canaries.
    BYTE unaligned_buf[64];
    memset(unaligned_buf, 0xA5, sizeof(unaligned_buf));
    memcpy(unaligned_buf + 3, &k_iid_itransfer_source, sizeof(GUID));
    void **unaligned_out = (void **)(unaligned_buf + 25);
    CHECK(pCreateFallback(&mock_folder, (const GUID *)(unaligned_buf + 3), unaligned_out) == S_OK);
    CHECK(unaligned_buf[2] == 0xA5 && unaligned_buf[19] == 0xA5);
    CHECK(unaligned_buf[24] == 0xA5 && unaligned_buf[33] == 0xA5);
    void *u_src = NULL;
    memcpy(&u_src, unaligned_out, sizeof(void *));
    CHECK(u_src != NULL);

    // Aliased riid == ppv in QueryInterface (+3 unaligned).
    BYTE qi_alias[32];
    memset(qi_alias, 0x5A, sizeof(qi_alias));
    memcpy(qi_alias + 3, &k_iid_itransfer_dest, sizeof(GUID));
    CHECK(com_qi(u_src, (const GUID *)(qi_alias + 3), (void **)(qi_alias + 3)) == S_OK);
    void *u_dst = NULL;
    memcpy(&u_dst, qi_alias + 3, sizeof(void *));
    CHECK((uintptr_t)u_dst == (uintptr_t)u_src + sizeof(void *));
    CHECK(com_release(u_dst) == 1u);
    CHECK(com_release(u_src) == 0u);

    // Aliased riid == ppv in #928 itself (+1 unaligned).
    BYTE create_alias[32];
    memset(create_alias, 0x3C, sizeof(create_alias));
    memcpy(create_alias + 1, &k_iid_itransfer_dest, sizeof(GUID));
    CHECK(pCreateFallback(
        &mock_folder, (const GUID *)(create_alias + 1), (void **)(create_alias + 1)) == S_OK);
    void *a_dst = NULL;
    memcpy(&a_dst, create_alias + 1, sizeof(void *));
    CHECK(a_dst != NULL);
    CHECK(com_release(a_dst) == 0u);
    CHECK(mock_folder.refs == 1);

    // 0x4000 PAGE_NOACCESS / PAGE_READONLY guard tests + post-AddRef VirtualProtect rollback.
    BYTE *region = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(region != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(region + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != 0);
    CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READONLY, &old_prot) != 0);
    CHECK(pCreateFallback(&mock_folder, &k_iid_itransfer_source, (void **)region) == E_POINTER);

    CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READWRITE, &old_prot) != 0);
    // Straddling riid and straddling ppv across PAGE_NOACCESS boundary.
    CHECK(pCreateFallback(
        &mock_folder, (const GUID *)(region + PAGE_STRIDE - 8u), &out) == E_POINTER);
    CHECK(pCreateFallback(
        &mock_folder, &k_iid_itransfer_source, (void **)(region + PAGE_STRIDE - 4u)) == E_POINTER);

    // Callback protects ppv PAGE_NOACCESS during psi->AddRef -> E_POINTER and psi released.
    mock_folder.protect_noaccess_on_addref = region;
    mock_folder.protect_ok = 0;
    CHECK(pCreateFallback(&mock_folder, &k_iid_itransfer_source, (void **)region) == E_POINTER);
    CHECK(mock_folder.protect_ok == 1);
    mock_folder.protect_noaccess_on_addref = NULL;
    CHECK(mock_folder.refs == 1);
    CHECK(VirtualProtect(region, PAGE_STRIDE, PAGE_READWRITE, &old_prot) != 0);

    // 7. Adversarial RemoveItem tests: errors, bad strings, tampering, reentry, depth cap.
    CHECK(pCreateFallback(&mock_folder, &k_iid_itransfer_source, &src) == S_OK);

    // Null / invalid psiSource rejected before BindToHandler.
    int binds_before = mock_folder.bind_calls;
    CHECK(ts_remove_item(src, NULL, 0) == E_POINTER);
    CHECK(ts_remove_item(src, region + PAGE_STRIDE, 0) == E_POINTER);
    CHECK(mock_folder.bind_calls == binds_before);

    // BindToHandler error propagated.
    mock_folder.bind_hr = E_ACCESSDENIED;
    CHECK(ts_remove_item(src, &mock_child, 0) == E_ACCESSDENIED);
    mock_folder.bind_hr = S_OK;
    CHECK(mock_stg.refs == 1);

    // GetDisplayName error propagated, IStorage released, DestroyElement not called.
    mock_child.display_hr = E_FAIL;
    CHECK(ts_remove_item(src, &mock_child, 0) == E_FAIL);
    mock_child.display_hr = S_OK;
    CHECK(mock_stg.destroy_calls == 0);
    CHECK(mock_stg.refs == 1);

    // Unreadable GetDisplayName pointer (PAGE_NOACCESS) -> E_POINTER, DestroyElement skipped.
    mock_child.display_raw_override = (WCHAR *)(region + PAGE_STRIDE);
    CHECK(ts_remove_item(src, &mock_child, 0) == E_POINTER);
    mock_child.display_raw_override = NULL;
    CHECK(mock_stg.destroy_calls == 0);
    CHECK(mock_stg.refs == 1);

    // Overlong unterminated GetDisplayName (> 4096 UTF-16 units) -> HRESULT_FILENAME_EXCED_RANGE.
    {
        WCHAR *huge = (WCHAR *)g_co_alloc(5000u * sizeof(WCHAR));
        CHECK(huge != NULL);
        for (size_t i = 0; i < 4999u; i++) huge[i] = L'A';
        huge[4999u] = 0;
        mock_child.display_raw_override = huge;
        CHECK(ts_remove_item(src, &mock_child, 0) == HR_FILENAME_EXCED_RANGE);
        mock_child.display_raw_override = NULL;
        CHECK(mock_stg.destroy_calls == 0);
        CHECK(mock_stg.refs == 1);
    }

    // DestroyElement error skips Commit(0) and propagates HRESULT.
    mock_stg.destroy_hr = E_ACCESSDENIED;
    CHECK(ts_remove_item(src, &mock_child, 0) == E_ACCESSDENIED);
    CHECK(mock_stg.destroy_calls == 1);
    CHECK(wstr_eq(mock_stg.last_destroyed, L"ElementX"));
    CHECK(mock_stg.commit_calls == 0);
    CHECK(mock_stg.refs == 1);
    mock_stg.destroy_hr = S_OK;

    // Commit(0) error propagated.
    mock_stg.commit_hr = HR_STG_E_MEDIUMFULL;
    CHECK(ts_remove_item(src, &mock_child, 0) == HR_STG_E_MEDIUMFULL);
    CHECK(mock_stg.commit_calls == 1);
    CHECK(mock_stg.last_commit_flags == 0u);
    CHECK(mock_stg.refs == 1);
    mock_stg.commit_hr = S_OK;

    // Mid-operation IStorage vtable tampering after DestroyElement caught before Commit.
    mock_stg.tamper_commit_on_destroy = 1;
    CHECK(ts_remove_item(src, &mock_child, 0) == E_POINTER);
    CHECK(mock_stg.commit_calls == 1);
    CHECK(mock_stg.refs == 1);
    mock_stg.tamper_commit_on_destroy = 0;
    mock_stg.vtbl = g_gstg_vtbl;

    // Recursive RemoveItem capped cleanly at depth bound -> E_FAIL.
    mock_folder.reentrant_remove_target = src;
    mock_folder.reentrant_remove_source = &mock_child;
    mock_folder.reentrant_depth = 0;
    CHECK(ts_remove_item(src, &mock_child, 0) == E_FAIL);
    CHECK(mock_folder.reentrant_depth == 16);
    CHECK(mock_folder.reentrant_last_hr == E_FAIL);
    mock_folder.reentrant_remove_target = NULL;
    mock_folder.reentrant_remove_source = NULL;

    // Reentrant Release dropping last external ref during DestroyElement -> pinned, no UAF.
    mock_stg.reentrant_release_on_destroy = src;
    CHECK(ts_remove_item(src, &mock_child, 0) == S_OK);
    CHECK(mock_stg.commit_calls == 2);
    CHECK(mock_stg.refs == 1);
    CHECK(mock_folder.refs == 1);

    // Tampered CTransferFallback two-slot header (slot 0 and slot 1) rejected.
    CHECK(pCreateFallback(&mock_folder, &k_iid_itransfer_source, &src) == S_OK);
    uintptr_t *hdr = (uintptr_t *)src;
    uintptr_t saved_slot0 = hdr[0];
    uintptr_t saved_slot1 = hdr[1];
    hdr[1] = (uintptr_t)&g_non_exec_data;
    CHECK(ts_remove_item(src, &mock_child, 0) == E_POINTER);
    CHECK(com_addref(src) == 0u);
    CHECK(com_release(src) == 0u);
    hdr[1] = saved_slot1;
    hdr[0] = (uintptr_t)&g_non_exec_data;
    // Invoke through offset +8 (ITransferDestination::QI) while slot 0 is tampered.
    void *tampered_dst = (void *)(hdr + 1);
    out = (void *)(uintptr_t)0x7777u;
    CHECK(com_qi(tampered_dst, &k_iid_iunknown, &out) == E_POINTER);
    CHECK(out == NULL);
    hdr[0] = saved_slot0;
    CHECK(com_release(src) == 0u);
    CHECK(mock_folder.refs == 1);

    CHECK(VirtualFree(region, 0, MEM_RELEASE) != 0);
    puts("PASS zero_transfer256");
    return 0;
}
