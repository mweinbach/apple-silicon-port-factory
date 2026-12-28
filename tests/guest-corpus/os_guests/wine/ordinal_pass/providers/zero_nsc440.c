// Dynamic Win64 guest regression for mf.dll!MFCreateNSCByteStreamPlugin:
//   HRESULT WINAPI MFCreateNSCByteStreamPlugin(REFIID riid, LPVOID *ppvHandler);
// Verified statically against retail AMD64 Windows 10 10.0.14393 mf.dll
// (ord #46, RVA 0x3cfb0):
//   - Calls CoCreateInstance(
//         &CLSID_NSCByteStreamPlugin {b084785c-dde0-4d30-8ca8-05a373e185be},
//         NULL,
//         CLSCTX_INPROC_SERVER (1),
//         riid,
//         ppvHandler).
//   - No built-in pretend NSC handler; returns REGDB_E_CLASSNOTREG when no
//     in-process guest class factory is registered.
//   - Checked unaligned memory, OutputSpan watches across CreateInstance
//     callbacks (HeapFree / ABA reuse / VirtualProtect / VirtualFree),
//     bounded reentrancy, COM identity, and genuine guest IMFByteStreamHandler
//     functional methods (GetMaxNumberOfBytesRequiredForResolution,
//     BeginCreateObject, EndCreateObject, CancelObjectCreation).
//
// Uses only an in-process guest IClassFactory / IMFByteStreamHandler registered
// via CoRegisterClassObject (zero external network, credentials, or host COM).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define N440_CLSCTX_INPROC_SERVER    1u
#define N440_CLSCTX_LOCAL_SERVER     4u
#define N440_REGCLS_SINGLEUSE        0u
#define N440_REGCLS_MULTIPLEUSE      1u
#define N440_MF_OBJECT_MEDIASOURCE   0u

#define N440_S_OK                    ((HRESULT)0x00000000L)
#define N440_S_FALSE                 ((HRESULT)0x00000001L)
#define N440_HR_POS_CUSTOM           ((HRESULT)0x00040123L)
#define N440_E_NOTIMPL               ((HRESULT)0x80004001L)
#define N440_E_NOINTERFACE           ((HRESULT)0x80004002L)
#define N440_E_POINTER               ((HRESULT)0x80004003L)
#define N440_E_FAIL                  ((HRESULT)0x80004005L)
#define N440_E_UNEXPECTED            ((HRESULT)0x8000FFFFL)
#define N440_CLASS_E_NOAGGREGATION   ((HRESULT)0x80040110L)
#define N440_CLASS_E_CLASSNOTAVAIL   ((HRESULT)0x80040111L)
#define N440_REGDB_E_CLASSNOTREG     ((HRESULT)0x80040154L)
#define N440_E_ACCESSDENIED          ((HRESULT)0x80070005L)
#define N440_E_OUTOFMEMORY           ((HRESULT)0x8007000EL)
#define N440_E_INVALIDARG            ((HRESULT)0x80070057L)

#define N440_MAX_HANDLERS            16u
#define N440_MAX_REENTRANCY_DEPTH    8u
#define N440_PAGE_STRIDE             0x4000u

static const GUID kIID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID kIID_IClassFactory = {
    0x00000001u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID kIID_IMFByteStreamHandler = {
    0xbb420aa4u, 0x765bu, 0x4a1fu,
    { 0x91u, 0xfeu, 0xd6u, 0xa8u, 0xa1u, 0x43u, 0x92u, 0x4cu }
};
static const GUID kCLSID_NSCByteStreamPlugin = {
    0xb084785cu, 0xdde0u, 0x4d30u,
    { 0x8cu, 0xa8u, 0x05u, 0xa3u, 0x73u, 0xe1u, 0x85u, 0xbeu }
};
static const GUID kIID_UnknownTest = {
    0x11223344u, 0x5566u, 0x7788u,
    { 0x99u, 0xaau, 0xbbu, 0xccu, 0xddu, 0xeeu, 0xffu, 0x00u }
};

typedef HRESULT (WINAPI *fn_mf_create_nsc_plugin)(const GUID *, void **);
typedef HRESULT (WINAPI *fn_co_init_ex)(LPVOID, DWORD);
typedef void    (WINAPI *fn_co_uninit)(void);
typedef HRESULT (WINAPI *fn_co_reg_class)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_co_revoke_class)(DWORD);

static int guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static void store_ptr_unaligned(void *dst, void *val) {
    memcpy(dst, &val, sizeof(val));
}

static void *load_ptr_unaligned(const void *src) {
    void *val = NULL;
    memcpy(&val, src, sizeof(val));
    return val;
}

static void store_u64_unaligned(void *dst, uint64_t val) {
    memcpy(dst, &val, sizeof(val));
}

static uint64_t load_u64_unaligned(const void *src) {
    uint64_t val = 0u;
    memcpy(&val, src, sizeof(val));
    return val;
}

// ---------------------------------------------------------------------------
// Guest IMFByteStreamHandler and IClassFactory fixtures
// ---------------------------------------------------------------------------

typedef struct NscHandler NscHandler;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(NscHandler *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(NscHandler *);
    ULONG   (WINAPI *Release)(NscHandler *);
    HRESULT (WINAPI *BeginCreateObject)(
        NscHandler *, void *, LPCWSTR, DWORD, void *, void **, void *, void *);
    HRESULT (WINAPI *EndCreateObject)(NscHandler *, void *, DWORD *, void **);
    HRESULT (WINAPI *CancelObjectCreation)(NscHandler *, void *);
    HRESULT (WINAPI *GetMaxNumberOfBytesRequiredForResolution)(NscHandler *, uint64_t *);
} NscHandlerVtbl;

_Static_assert(sizeof(GUID) == 16u, "GUID size");
_Static_assert(offsetof(NscHandlerVtbl, QueryInterface) == 0x00u, "slot 0");
_Static_assert(offsetof(NscHandlerVtbl, AddRef) == 0x08u, "slot 1");
_Static_assert(offsetof(NscHandlerVtbl, Release) == 0x10u, "slot 2");
_Static_assert(offsetof(NscHandlerVtbl, BeginCreateObject) == 0x18u, "slot 3");
_Static_assert(offsetof(NscHandlerVtbl, EndCreateObject) == 0x20u, "slot 4");
_Static_assert(offsetof(NscHandlerVtbl, CancelObjectCreation) == 0x28u, "slot 5");
_Static_assert(offsetof(NscHandlerVtbl, GetMaxNumberOfBytesRequiredForResolution) == 0x30u, "slot 6");

struct NscHandler {
    const NscHandlerVtbl *lpVtbl;
    unsigned id;
    LONG refs;
    uint64_t max_bytes;
    int pending;
    int canceled;
    DWORD last_flags;
    unsigned qi_calls;
    unsigned addref_calls;
    unsigned release_calls;
    unsigned begin_calls;
    unsigned end_calls;
    unsigned cancel_calls;
    unsigned get_max_calls;
};

typedef struct NscFactory NscFactory;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(NscFactory *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(NscFactory *);
    ULONG   (WINAPI *Release)(NscFactory *);
    HRESULT (WINAPI *CreateInstance)(NscFactory *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(NscFactory *, BOOL);
} NscFactoryVtbl;

_Static_assert(offsetof(NscFactoryVtbl, CreateInstance) == 0x18u, "IClassFactory::CreateInstance slot 3");

struct NscFactory {
    const NscFactoryVtbl *lpVtbl;
    LONG refs;
    unsigned qi_calls;
    unsigned addref_calls;
    unsigned release_calls;
    unsigned create_calls;
    unsigned lock_calls;
    int saw_iid;
    void *last_outer;
    GUID last_iid;
};

enum {
    ACT_NORMAL = 0,
    ACT_RETURN_NULL_ON_SUCCESS = 1,
    ACT_RETURN_BROKEN_SLOT6 = 2,
    ACT_REENTER_ONCE = 3,
    ACT_REENTER_UNBOUNDED = 4,
    ACT_HEAP_FREE_TARGET = 5,
    ACT_HEAP_FREE_REALLOC_TARGET = 6,
    ACT_PROTECT_RO_TARGET = 7,
    ACT_VIRTUAL_FREE_TARGET = 8
};

typedef struct {
    HRESULT create_hr;
    HRESULT reenter_inner_hr;
    int action;
    int refuse_factory_qi;
    void *watched_target;
    void *realloc_block;
    HRESULT nested_hr;
    void *nested_obj;
    unsigned unbounded_calls;
    fn_mf_create_nsc_plugin create_plugin;
} TestConfig;

static TestConfig g_cfg;
static NscHandler g_handlers[N440_MAX_HANDLERS];
static unsigned g_next_handler = 0u;

static HRESULT WINAPI handler_qi(NscHandler *self, const GUID *riid, void **ppv) {
    ++self->qi_calls;
    if (!ppv || !riid) {
        return N440_E_POINTER;
    }
    store_ptr_unaligned(ppv, NULL);
    if (guid_eq(riid, &kIID_IUnknown) || guid_eq(riid, &kIID_IMFByteStreamHandler)) {
        InterlockedIncrement(&self->refs);
        store_ptr_unaligned(ppv, self);
        return N440_S_OK;
    }
    return N440_E_NOINTERFACE;
}

static ULONG WINAPI handler_addref(NscHandler *self) {
    ++self->addref_calls;
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI handler_release(NscHandler *self) {
    ++self->release_calls;
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI handler_begin_create_object(
    NscHandler *self,
    void *byte_stream,
    LPCWSTR url,
    DWORD flags,
    void *props,
    void **pp_cancel_cookie,
    void *callback,
    void *state
) {
    (void)url;
    (void)props;
    (void)state;
    if (pp_cancel_cookie != NULL) {
        store_ptr_unaligned(pp_cancel_cookie, NULL);
    }
    if (byte_stream == NULL || callback == NULL) {
        return N440_E_INVALIDARG;
    }
    self->last_flags = flags;
    self->pending = 1;
    self->canceled = 0;
    ++self->begin_calls;
    return N440_S_OK;
}

static HRESULT WINAPI handler_end_create_object(
    NscHandler *self,
    void *result,
    DWORD *p_obj_type,
    void **pp_object
) {
    if (result == NULL || p_obj_type == NULL || pp_object == NULL) {
        return N440_E_INVALIDARG;
    }
    store_ptr_unaligned(pp_object, NULL);
    if (!self->pending || self->canceled) {
        return N440_E_UNEXPECTED;
    }
    self->pending = 0;
    ++self->end_calls;
    DWORD ty = N440_MF_OBJECT_MEDIASOURCE;
    memcpy(p_obj_type, &ty, sizeof(ty));
    InterlockedIncrement(&self->refs);
    store_ptr_unaligned(pp_object, self);
    return N440_S_OK;
}

static HRESULT WINAPI handler_cancel_object_creation(NscHandler *self, void *cookie) {
    (void)cookie;
    self->pending = 0;
    self->canceled = 1;
    ++self->cancel_calls;
    return N440_S_OK;
}

static HRESULT WINAPI handler_get_max_bytes(NscHandler *self, uint64_t *pqw_bytes) {
    if (pqw_bytes == NULL) {
        return N440_E_POINTER;
    }
    store_u64_unaligned(pqw_bytes, self->max_bytes);
    ++self->get_max_calls;
    return N440_S_OK;
}

static const NscHandlerVtbl kHandlerVtbl = {
    handler_qi,
    handler_addref,
    handler_release,
    handler_begin_create_object,
    handler_end_create_object,
    handler_cancel_object_creation,
    handler_get_max_bytes
};

static const NscHandlerVtbl kBrokenHandlerVtbl = {
    handler_qi,
    handler_addref,
    handler_release,
    handler_begin_create_object,
    handler_end_create_object,
    handler_cancel_object_creation,
    NULL
};

static HRESULT WINAPI factory_qi(NscFactory *self, const GUID *riid, void **ppv) {
    ++self->qi_calls;
    if (!ppv || !riid) {
        return N440_E_POINTER;
    }
    store_ptr_unaligned(ppv, NULL);
    if (g_cfg.refuse_factory_qi && guid_eq(riid, &kIID_IClassFactory)) {
        return N440_E_NOINTERFACE;
    }
    if (guid_eq(riid, &kIID_IUnknown) || guid_eq(riid, &kIID_IClassFactory)) {
        InterlockedIncrement(&self->refs);
        store_ptr_unaligned(ppv, self);
        return N440_S_OK;
    }
    return N440_E_NOINTERFACE;
}

static ULONG WINAPI factory_addref(NscFactory *self) {
    ++self->addref_calls;
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI factory_release(NscFactory *self) {
    ++self->release_calls;
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI factory_create(
    NscFactory *self,
    void *outer,
    const GUID *riid,
    void **ppv
) {
    ++self->create_calls;
    self->last_outer = outer;
    if (riid != NULL) {
        memcpy(&self->last_iid, riid, sizeof(GUID));
        self->saw_iid = 1;
    } else {
        memset(&self->last_iid, 0, sizeof(GUID));
        self->saw_iid = 0;
    }
    if (ppv == NULL) {
        return N440_E_POINTER;
    }
    store_ptr_unaligned(ppv, NULL);
    if (outer != NULL) {
        return N440_CLASS_E_NOAGGREGATION;
    }
    if (riid == NULL ||
        (!guid_eq(riid, &kIID_IUnknown) && !guid_eq(riid, &kIID_IMFByteStreamHandler))) {
        return N440_E_NOINTERFACE;
    }

    int action = g_cfg.action;
    if (action == ACT_RETURN_NULL_ON_SUCCESS) {
        return N440_S_OK;
    }
    if (action == ACT_REENTER_ONCE && g_cfg.create_plugin != NULL) {
        g_cfg.action = ACT_NORMAL;
        HRESULT saved_hr = g_cfg.create_hr;
        g_cfg.create_hr = g_cfg.reenter_inner_hr;
        void *inner_obj = (void *)(uintptr_t)0x33u;
        g_cfg.nested_hr = g_cfg.create_plugin(&kIID_IMFByteStreamHandler, &inner_obj);
        g_cfg.nested_obj = inner_obj;
        g_cfg.create_hr = saved_hr;
    } else if (action == ACT_REENTER_UNBOUNDED && g_cfg.create_plugin != NULL) {
        ++g_cfg.unbounded_calls;
        void *deep = NULL;
        HRESULT hr = g_cfg.create_plugin(&kIID_IMFByteStreamHandler, &deep);
        if (SUCCEEDED(hr) && deep != NULL) {
            NscHandler *h = (NscHandler *)deep;
            h->lpVtbl->Release(h);
        }
        return hr;
    } else if (action == ACT_HEAP_FREE_TARGET || action == ACT_HEAP_FREE_REALLOC_TARGET) {
        void *target = g_cfg.watched_target;
        g_cfg.watched_target = NULL;
        if (target != NULL) {
            HANDLE heap = GetProcessHeap();
            (void)HeapFree(heap, 0u, target);
            if (action == ACT_HEAP_FREE_REALLOC_TARGET) {
                void *repl = HeapAlloc(heap, 0u, 16u);
                if (repl != NULL) {
                    memset(repl, 0x5A, 16u);
                    g_cfg.realloc_block = repl;
                }
            }
        }
    } else if (action == ACT_PROTECT_RO_TARGET) {
        void *target = g_cfg.watched_target;
        g_cfg.watched_target = NULL;
        if (target != NULL) {
            DWORD old_prot = 0u;
            (void)VirtualProtect(target, N440_PAGE_STRIDE, PAGE_READONLY, &old_prot);
        }
    } else if (action == ACT_VIRTUAL_FREE_TARGET) {
        void *target = g_cfg.watched_target;
        g_cfg.watched_target = NULL;
        if (target != NULL) {
            (void)VirtualFree(target, 0u, MEM_RELEASE);
        }
    }

    if (FAILED(g_cfg.create_hr)) {
        return g_cfg.create_hr;
    }
    if (g_next_handler >= N440_MAX_HANDLERS) {
        return N440_E_OUTOFMEMORY;
    }
    unsigned slot = g_next_handler++;
    NscHandler *h = &g_handlers[slot];
    memset(h, 0, sizeof(*h));
    h->lpVtbl = (action == ACT_RETURN_BROKEN_SLOT6) ? &kBrokenHandlerVtbl : &kHandlerVtbl;
    h->id = slot;
    h->refs = 1;
    h->max_bytes = 4096ull + (uint64_t)slot * 512ull;
    store_ptr_unaligned(ppv, h);
    return g_cfg.create_hr;
}

static HRESULT WINAPI factory_lock(NscFactory *self, BOOL lock) {
    (void)lock;
    ++self->lock_calls;
    return N440_S_OK;
}

static const NscFactoryVtbl kFactoryVtbl = {
    factory_qi,
    factory_addref,
    factory_release,
    factory_create,
    factory_lock
};

static NscFactory g_factory;

static void reset_case(HRESULT create_hr, int action) {
    g_cfg.create_hr = create_hr;
    g_cfg.reenter_inner_hr = N440_S_OK;
    g_cfg.action = action;
    g_cfg.refuse_factory_qi = 0;
    g_cfg.watched_target = NULL;
    g_cfg.realloc_block = NULL;
    g_cfg.nested_hr = N440_E_FAIL;
    g_cfg.nested_obj = NULL;
    g_cfg.unbounded_calls = 0u;
    memset(g_handlers, 0, sizeof(g_handlers));
    g_next_handler = 0u;
    g_factory.create_calls = 0u;
    g_factory.lock_calls = 0u;
    g_factory.saw_iid = 0;
    g_factory.last_outer = (void *)(uintptr_t)0x1u;
    memset(&g_factory.last_iid, 0, sizeof(GUID));
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE mf = LoadLibraryW(L"mf.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(mf != NULL && ole32 != NULL);
    CHECK(is_port_builtin(mf) && is_port_builtin(ole32));

    fn_mf_create_nsc_plugin p_create_nsc =
        (fn_mf_create_nsc_plugin)(void *)GetProcAddress(mf, "MFCreateNSCByteStreamPlugin");
    CHECK(p_create_nsc != NULL);

    fn_co_init_ex p_co_init_ex =
        (fn_co_init_ex)(void *)GetProcAddress(ole32, "CoInitializeEx");
    fn_co_uninit p_co_uninit =
        (fn_co_uninit)(void *)GetProcAddress(ole32, "CoUninitialize");
    fn_co_reg_class p_co_reg =
        (fn_co_reg_class)(void *)GetProcAddress(ole32, "CoRegisterClassObject");
    fn_co_revoke_class p_co_revoke =
        (fn_co_revoke_class)(void *)GetProcAddress(ole32, "CoRevokeClassObject");
    CHECK(p_co_init_ex && p_co_uninit && p_co_reg && p_co_revoke);

    CHECK(SUCCEEDED(p_co_init_ex(NULL, 0u)));

    g_cfg.create_plugin = p_create_nsc;
    memset(&g_factory, 0, sizeof(g_factory));
    g_factory.lpVtbl = &kFactoryVtbl;
    g_factory.refs = 1;

    // -----------------------------------------------------------------------
    // 1. Unregistered CLSID and parameter / checked-memory validation
    // -----------------------------------------------------------------------
    {
        BYTE *ro_page = (BYTE *)VirtualAlloc(
            NULL, N440_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READONLY);
        BYTE *noaccess = (BYTE *)VirtualAlloc(
            NULL, N440_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
        CHECK(ro_page != NULL && noaccess != NULL);

        void *out = (void *)(uintptr_t)0xdeadbeefu;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, NULL) == N440_E_INVALIDARG);
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, (void **)ro_page) == N440_E_POINTER);
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, (void **)noaccess) == N440_E_POINTER);
        CHECK(p_create_nsc(NULL, &out) == N440_E_POINTER && out == NULL);
        out = (void *)(uintptr_t)0x1234u;
        CHECK(p_create_nsc((const GUID *)noaccess, &out) == N440_E_POINTER && out == NULL);

        HANDLE heap = GetProcessHeap();
        void *short_out = HeapAlloc(heap, 0u, 4u);
        void *short_iid = HeapAlloc(heap, 0u, 8u);
        CHECK(short_out != NULL && short_iid != NULL);
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, (void **)short_out) == N440_E_POINTER);
        out = (void *)(uintptr_t)0x5678u;
        CHECK(p_create_nsc((const GUID *)short_iid, &out) == N440_E_POINTER && out == NULL);
        CHECK(HeapFree(heap, 0u, short_out));
        CHECK(HeapFree(heap, 0u, short_iid));

        // No built-in pretend NSC handler: returns REGDB_E_CLASSNOTREG.
        out = (void *)(uintptr_t)0x9999u;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, &out) == N440_REGDB_E_CLASSNOTREG);
        CHECK(out == NULL);
        out = (void *)(uintptr_t)0x8888u;
        CHECK(p_create_nsc(&kIID_IUnknown, &out) == N440_REGDB_E_CLASSNOTREG);
        CHECK(out == NULL);
        CHECK(g_factory.create_calls == 0u);

        CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
        CHECK(VirtualFree(noaccess, 0u, MEM_RELEASE));
    }

    // -----------------------------------------------------------------------
    // 2. Wrong CLSCTX (LOCAL_SERVER + SINGLEUSE): must NOT match INPROC
    // -----------------------------------------------------------------------
    {
        reset_case(N440_S_OK, ACT_NORMAL);
        DWORD local_cookie = 0u;
        CHECK(p_co_reg(
            &kCLSID_NSCByteStreamPlugin,
            &g_factory,
            N440_CLSCTX_LOCAL_SERVER,
            N440_REGCLS_SINGLEUSE,
            &local_cookie) == N440_S_OK);
        CHECK(local_cookie != 0u && g_factory.refs == 2);

        void *out = (void *)(uintptr_t)0x1111u;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, &out) == N440_REGDB_E_CLASSNOTREG);
        CHECK(out == NULL);
        CHECK(g_factory.create_calls == 0u);
        CHECK(g_next_handler == 0u);

        CHECK(p_co_revoke(local_cookie) == N440_S_OK);
        CHECK(g_factory.refs == 1);
    }

    // -----------------------------------------------------------------------
    // 3. Register guest in-process IClassFactory for CLSID_NSCByteStreamPlugin
    // -----------------------------------------------------------------------
    DWORD cookie = 0u;
    CHECK(p_co_reg(
        &kCLSID_NSCByteStreamPlugin,
        &g_factory,
        N440_CLSCTX_INPROC_SERVER,
        N440_REGCLS_MULTIPLEUSE,
        &cookie) == N440_S_OK);
    CHECK(cookie != 0u && g_factory.refs == 2);

    // -----------------------------------------------------------------------
    // 4. Positive path: genuine guest IMFByteStreamHandler methods & identity
    // -----------------------------------------------------------------------
    {
        reset_case(N440_S_OK, ACT_NORMAL);
        void *raw = NULL;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, &raw) == N440_S_OK);
        CHECK(raw == (void *)&g_handlers[0]);
        CHECK(g_factory.create_calls == 1u);
        CHECK(g_factory.lock_calls == 0u);
        CHECK(g_factory.last_outer == NULL);
        CHECK(g_factory.saw_iid == 1 && guid_eq(&g_factory.last_iid, &kIID_IMFByteStreamHandler));
        CHECK(g_factory.refs == 2);

        NscHandler *h = (NscHandler *)raw;
        CHECK(h->refs == 1);

        // Functional GetMaxNumberOfBytesRequiredForResolution into unaligned buffer.
        unsigned char max_buf[16];
        memset(max_buf, 0xAA, sizeof(max_buf));
        CHECK(h->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(
            h, (uint64_t *)(void *)(max_buf + 3)) == N440_S_OK);
        CHECK(load_u64_unaligned(max_buf + 3) == 4096ull);
        CHECK(max_buf[2] == 0xAAu && max_buf[11] == 0xAAu);
        CHECK(h->get_max_calls == 1u);

        // Functional BeginCreateObject / EndCreateObject / CancelObjectCreation.
        void *cancel_cookie = (void *)(uintptr_t)0x77u;
        CHECK(h->lpVtbl->BeginCreateObject(
            h,
            (void *)(uintptr_t)0x100u,
            L"C:\\station.nsc",
            0x21u,
            NULL,
            &cancel_cookie,
            (void *)(uintptr_t)0x200u,
            NULL) == N440_S_OK);
        CHECK(cancel_cookie == NULL);
        CHECK(h->begin_calls == 1u && h->last_flags == 0x21u);

        DWORD obj_type = 99u;
        void *media_obj = NULL;
        CHECK(h->lpVtbl->EndCreateObject(
            h, (void *)(uintptr_t)0x300u, &obj_type, &media_obj) == N440_S_OK);
        CHECK(obj_type == N440_MF_OBJECT_MEDIASOURCE);
        CHECK(media_obj == raw && h->refs == 2 && h->end_calls == 1u);
        CHECK(h->lpVtbl->Release(h) == 1u);

        CHECK(h->lpVtbl->CancelObjectCreation(h, NULL) == N440_S_OK);
        CHECK(h->cancel_calls == 1u);
        CHECK(h->lpVtbl->EndCreateObject(
            h, (void *)(uintptr_t)0x300u, &obj_type, &media_obj) == N440_E_UNEXPECTED);
        CHECK(media_obj == NULL);

        // COM identity: QI(IUnknown) == raw == QI(IMFByteStreamHandler).
        void *unk = NULL;
        void *again = NULL;
        void *bad = (void *)(uintptr_t)0x42u;
        CHECK(h->lpVtbl->QueryInterface(h, &kIID_IUnknown, &unk) == N440_S_OK);
        CHECK(unk == raw && h->refs == 2);
        CHECK(((NscHandler *)unk)->lpVtbl->QueryInterface(
            (NscHandler *)unk, &kIID_IMFByteStreamHandler, &again) == N440_S_OK);
        CHECK(again == raw && h->refs == 3);
        CHECK(h->lpVtbl->QueryInterface(h, &kIID_UnknownTest, &bad) == N440_E_NOINTERFACE);
        CHECK(bad == NULL && h->refs == 3);

        CHECK(h->lpVtbl->Release(h) == 2u);
        CHECK(h->lpVtbl->Release(h) == 1u);
        CHECK(h->lpVtbl->Release(h) == 0u);
        CHECK(h->refs == 0);

        // Create via IID_IUnknown -> QI(IMFByteStreamHandler) -> functional method.
        void *u0 = NULL;
        void *h0_raw = NULL;
        CHECK(p_create_nsc(&kIID_IUnknown, &u0) == N440_S_OK);
        CHECK(u0 == (void *)&g_handlers[1]);
        NscHandler *h0 = (NscHandler *)u0;
        CHECK(h0->lpVtbl->QueryInterface(h0, &kIID_IMFByteStreamHandler, &h0_raw) == N440_S_OK);
        CHECK(h0_raw == u0 && h0->refs == 2);
        uint64_t q = 0u;
        CHECK(h0->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(h0, &q) == N440_S_OK);
        CHECK(q == 4608ull);
        CHECK(h0->lpVtbl->Release(h0) == 1u);
        CHECK(h0->lpVtbl->Release(h0) == 0u);
    }

    // -----------------------------------------------------------------------
    // 5. Unaligned riid/ppv and aliased riid == ppv
    // -----------------------------------------------------------------------
    {
        reset_case(N440_S_OK, ACT_NORMAL);
        unsigned char iid_buf[24];
        unsigned char out_buf[16];
        memset(iid_buf, 0xCC, sizeof(iid_buf));
        memset(out_buf, 0xDD, sizeof(out_buf));
        memcpy(iid_buf + 1, &kIID_IMFByteStreamHandler, sizeof(GUID));

        CHECK(p_create_nsc(
            (const GUID *)(const void *)(iid_buf + 1),
            (void **)(void *)(out_buf + 3)) == N440_S_OK);
        CHECK(out_buf[2] == 0xDDu && out_buf[11] == 0xDDu);
        NscHandler *h1 = (NscHandler *)load_ptr_unaligned(out_buf + 3);
        CHECK(h1 == &g_handlers[0]);

        unsigned char alias_buf[24];
        memset(alias_buf, 0xEE, sizeof(alias_buf));
        memcpy(alias_buf + 1, &kIID_IMFByteStreamHandler, sizeof(GUID));
        CHECK(p_create_nsc(
            (const GUID *)(const void *)(alias_buf + 1),
            (void **)(void *)(alias_buf + 1)) == N440_S_OK);
        CHECK(alias_buf[0] == 0xEEu);
        NscHandler *h2 = (NscHandler *)load_ptr_unaligned(alias_buf + 1);
        CHECK(h2 == &g_handlers[1] && h2 != h1);

        uint64_t q1 = 0u, q2 = 0u;
        CHECK(h1->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(h1, &q1) == N440_S_OK);
        CHECK(h2->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(h2, &q2) == N440_S_OK);
        CHECK(q1 == 4096ull && q2 == 4608ull);

        CHECK(h1->lpVtbl->Release(h1) == 0u);
        CHECK(h2->lpVtbl->Release(h2) == 0u);
    }

    // -----------------------------------------------------------------------
    // 6. Positive custom HRESULTs, failures, factory QI refusal, broken vtable
    // -----------------------------------------------------------------------
    {
        const HRESULT pos_hrs[2] = { N440_S_FALSE, N440_HR_POS_CUSTOM };
        for (size_t i = 0u; i < 2u; ++i) {
            reset_case(pos_hrs[i], ACT_NORMAL);
            void *raw = NULL;
            CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, &raw) == pos_hrs[i]);
            CHECK(raw == (void *)&g_handlers[0]);
            NscHandler *h = (NscHandler *)raw;
            CHECK(h->lpVtbl->Release(h) == 0u);
        }

        const HRESULT err_hrs[4] = {
            N440_CLASS_E_CLASSNOTAVAIL, N440_E_OUTOFMEMORY, N440_E_FAIL, N440_E_ACCESSDENIED
        };
        for (size_t i = 0u; i < 4u; ++i) {
            reset_case(err_hrs[i], ACT_NORMAL);
            void *raw = (void *)(uintptr_t)0x55u;
            CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, &raw) == err_hrs[i]);
            CHECK(raw == NULL && g_next_handler == 0u);
        }

        reset_case(N440_S_OK, ACT_NORMAL);
        void *raw = (void *)(uintptr_t)0x66u;
        CHECK(p_create_nsc(&kIID_UnknownTest, &raw) == N440_E_NOINTERFACE);
        CHECK(raw == NULL && g_next_handler == 0u);

        reset_case(N440_S_OK, ACT_NORMAL);
        g_cfg.refuse_factory_qi = 1;
        raw = (void *)(uintptr_t)0x77u;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, &raw) == N440_E_NOINTERFACE);
        CHECK(raw == NULL && g_factory.create_calls == 0u && g_factory.refs == 2);

        reset_case(N440_S_OK, ACT_RETURN_NULL_ON_SUCCESS);
        raw = (void *)(uintptr_t)0x88u;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, &raw) == N440_E_NOINTERFACE);
        CHECK(raw == NULL);

        // Broken slot 6 on IMFByteStreamHandler -> rejected & released with zero leak.
        reset_case(N440_S_OK, ACT_RETURN_BROKEN_SLOT6);
        raw = (void *)(uintptr_t)0x99u;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, &raw) == N440_E_NOTIMPL);
        CHECK(raw == NULL);
        CHECK(g_next_handler == 1u && g_handlers[0].release_calls == 1u && g_handlers[0].refs == 0);
    }

    // -----------------------------------------------------------------------
    // 7. OutputSpan watches across CreateInstance callbacks
    // -----------------------------------------------------------------------
    {
        HANDLE heap = GetProcessHeap();

        // 7a. HeapFree during callback -> E_POINTER + clean Release of created handler.
        void *heap_out = HeapAlloc(heap, 0u, 16u);
        CHECK(heap_out != NULL);
        reset_case(N440_S_OK, ACT_HEAP_FREE_TARGET);
        g_cfg.watched_target = heap_out;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, (void **)heap_out) == N440_E_POINTER);
        CHECK(g_next_handler == 1u && g_handlers[0].release_calls == 1u && g_handlers[0].refs == 0);

        // 7b. HeapFree + immediate HeapAlloc reuse (ABA) -> E_POINTER + sentinel intact.
        void *aba_out = HeapAlloc(heap, 0u, 16u);
        CHECK(aba_out != NULL);
        reset_case(N440_S_OK, ACT_HEAP_FREE_REALLOC_TARGET);
        g_cfg.watched_target = aba_out;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, (void **)aba_out) == N440_E_POINTER);
        CHECK(g_next_handler == 1u && g_handlers[0].release_calls == 1u && g_handlers[0].refs == 0);
        if (g_cfg.realloc_block != NULL) {
            const unsigned char *p = (const unsigned char *)g_cfg.realloc_block;
            for (size_t i = 0u; i < 16u; ++i) {
                CHECK(p[i] == 0x5Au);
            }
            CHECK(HeapFree(heap, 0u, g_cfg.realloc_block));
        }

        // 7c. VirtualProtect(PAGE_READONLY) during callback -> E_POINTER + clean Release.
        BYTE *vm_ro = (BYTE *)VirtualAlloc(
            NULL, N440_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(vm_ro != NULL);
        reset_case(N440_S_OK, ACT_PROTECT_RO_TARGET);
        g_cfg.watched_target = vm_ro;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, (void **)vm_ro) == N440_E_POINTER);
        CHECK(g_next_handler == 1u && g_handlers[0].release_calls == 1u && g_handlers[0].refs == 0);
        CHECK(load_ptr_unaligned(vm_ro) == NULL);
        CHECK(VirtualFree(vm_ro, 0u, MEM_RELEASE));

        // 7d. VirtualFree during callback -> E_POINTER + clean Release.
        BYTE *vm_free = (BYTE *)VirtualAlloc(
            NULL, N440_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(vm_free != NULL);
        reset_case(N440_S_OK, ACT_VIRTUAL_FREE_TARGET);
        g_cfg.watched_target = vm_free;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, (void **)vm_free) == N440_E_POINTER);
        CHECK(g_next_handler == 1u && g_handlers[0].release_calls == 1u && g_handlers[0].refs == 0);
    }

    // -----------------------------------------------------------------------
    // 8. Reentrancy: nested success, nested failure, and bounded recursion
    // -----------------------------------------------------------------------
    {
        // 8a. Nested success: both outer and inner create distinct functional handlers.
        reset_case(N440_S_OK, ACT_REENTER_ONCE);
        g_cfg.reenter_inner_hr = N440_S_OK;
        void *outer_raw = NULL;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, &outer_raw) == N440_S_OK);
        CHECK(g_cfg.nested_hr == N440_S_OK);
        CHECK(outer_raw != NULL && g_cfg.nested_obj != NULL && outer_raw != g_cfg.nested_obj);
        CHECK(g_factory.create_calls == 2u && g_next_handler == 2u);

        NscHandler *h_inner = (NscHandler *)g_cfg.nested_obj;
        NscHandler *h_outer = (NscHandler *)outer_raw;
        uint64_t qi = 0u, qo = 0u;
        CHECK(h_inner->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(h_inner, &qi) == N440_S_OK);
        CHECK(h_outer->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(h_outer, &qo) == N440_S_OK);
        CHECK(qi != qo);
        CHECK(h_inner->lpVtbl->Release(h_inner) == 0u);
        CHECK(h_outer->lpVtbl->Release(h_outer) == 0u);

        // 8b. Nested failure: inner fails cleanly while outer still succeeds.
        reset_case(N440_S_OK, ACT_REENTER_ONCE);
        g_cfg.reenter_inner_hr = N440_E_FAIL;
        outer_raw = NULL;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, &outer_raw) == N440_S_OK);
        CHECK(g_cfg.nested_hr == N440_E_FAIL && g_cfg.nested_obj == NULL);
        CHECK(outer_raw == (void *)&g_handlers[0]);
        CHECK(((NscHandler *)outer_raw)->lpVtbl->Release((NscHandler *)outer_raw) == 0u);

        // 8c. Unbounded recursion hits bounded depth cleanly with E_UNEXPECTED.
        reset_case(N440_S_OK, ACT_REENTER_UNBOUNDED);
        outer_raw = (void *)(uintptr_t)0x1u;
        CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, &outer_raw) == N440_E_UNEXPECTED);
        CHECK(outer_raw == NULL);
        CHECK(g_cfg.unbounded_calls == N440_MAX_REENTRANCY_DEPTH);
        CHECK(g_next_handler == 0u);
        CHECK(g_factory.refs == 2);
    }

    // -----------------------------------------------------------------------
    // 9. Revoke registration: factory released cleanly, calls fail again
    // -----------------------------------------------------------------------
    CHECK(p_co_revoke(cookie) == N440_S_OK);
    CHECK(g_factory.refs == 1);

    reset_case(N440_S_OK, ACT_NORMAL);
    void *after_revoke = (void *)(uintptr_t)0x44u;
    CHECK(p_create_nsc(&kIID_IMFByteStreamHandler, &after_revoke) == N440_REGDB_E_CLASSNOTREG);
    CHECK(after_revoke == NULL);
    CHECK(g_factory.create_calls == 0u && g_next_handler == 0u);

    p_co_uninit();
    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(mf));
    puts("PASS zero_nsc440");
    return 0;
}
