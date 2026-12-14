// Dynamic Win64 guest test for retail-verified mf.dll!MFGetMultipleServiceProviders
// (forwarded to MFCORE.MFGetMultipleServiceProviders, RVA 0x1bbda0 in mfcore.dll
// 10.0.22621.382 / 0x1893f0 in 10.0.26100.9818) and live IMFGetMultipleServiceProviders
// consumers (CMediaSession, CPMPSession, CSeqSource) plus private pinned IMFCollection.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define BIND(mod, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((mod), #name);    \
    CHECK(p##name != NULL)

#define MF_VERSION_VAL                   0x00020070u
#define MF_RESOLUTION_MEDIASOURCE_VAL    0x00000001u
#define MF_OBJECT_MEDIASOURCE_VAL        0u
#define MF_TOPOLOGY_OUTPUT_NODE_VAL      0u
#define MF_TOPOLOGY_SOURCESTREAM_VAL     1u
#define MFSESSION_SETTOPOLOGY_IMMED_VAL  0x00000001u
#define MFPMPSESSION_IN_PROCESS_VAL      0x00000002u

#define HR_OK                            ((HRESULT)0x00000000L)
#define HR_NOTIMPL                       ((HRESULT)0x80004001L)
#define HR_NOINTERFACE                   ((HRESULT)0x80004002L)
#define HR_POINTER                       ((HRESULT)0x80004003L)
#define HR_UNEXPECTED                    ((HRESULT)0x8000FFFFL)
#define HR_OUTOFMEMORY                   ((HRESULT)0x8007000EL)
#define HR_INVALIDARG                    ((HRESULT)0x80070057L)
#define HR_MF_UNSUPPORTED_SERVICE        ((HRESULT)0xC00D36BAL)
#define HR_MF_SHUTDOWN                   ((HRESULT)0xC00D3E85L)

typedef HRESULT (WINAPI *PFN_MFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PFN_MFShutdown)(void);
typedef HRESULT (WINAPI *PFN_MFCreateAttributes)(void **, UINT32);
typedef HRESULT (WINAPI *PFN_MFCreateCollection)(void **);
typedef HRESULT (WINAPI *PFN_MFCreateMFByteStreamOnStream)(void *, void **);
typedef HRESULT (WINAPI *PFN_CreateStreamOnHGlobal)(HGLOBAL, BOOL, void **);
typedef HRESULT (WINAPI *PFN_MFGetMultipleServiceProviders)(void *, const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *PFN_MFGetService)(void *, const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *PFN_MFCreateMediaSession)(void *, void **);
typedef HRESULT (WINAPI *PFN_MFCreatePMPServer)(DWORD, void **);
typedef HRESULT (WINAPI *PFN_MFCreatePMPMediaSession)(DWORD, void *, void **, void **);
typedef HRESULT (WINAPI *PFN_MFCreateSequencerSource)(void *, void **);
typedef HRESULT (WINAPI *PFN_MFCreateTopology)(void **);
typedef HRESULT (WINAPI *PFN_MFCreateTopologyNode)(DWORD, void **);
typedef HRESULT (WINAPI *PFN_MFCreateVideoRenderer)(const GUID *, void **);
typedef HRESULT (WINAPI *PFN_MFCreateSAMIByteStreamPlugin)(const GUID *, void **);

typedef HRESULT (WINAPI *PFN_QI)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *PFN_AddRef)(void *);
typedef ULONG   (WINAPI *PFN_Release)(void *);
typedef HRESULT (WINAPI *PFN_Slot0)(void *);
typedef HRESULT (WINAPI *PFN_Slot1_Ptr)(void *, void **);
typedef HRESULT (WINAPI *PFN_Slot1_U32Ptr)(void *, DWORD *);
typedef HRESULT (WINAPI *PFN_Slot1_Obj)(void *, void *);
typedef HRESULT (WINAPI *PFN_Slot1_U64)(void *, uint64_t);
typedef HRESULT (WINAPI *PFN_Slot2_U32Ptr)(void *, DWORD, void **);
typedef HRESULT (WINAPI *PFN_Slot2_U32Obj)(void *, DWORD, void *);
typedef HRESULT (WINAPI *PFN_Slot2_GuidObj)(void *, const GUID *, void *);
typedef HRESULT (WINAPI *PFN_Slot3_Write)(void *, const BYTE *, DWORD, DWORD *);
typedef HRESULT (WINAPI *PFN_Slot3_GetSd)(void *, DWORD, BOOL *, void **);
typedef HRESULT (WINAPI *PFN_Slot3_Connect)(void *, DWORD, void *, DWORD);
typedef HRESULT (WINAPI *PFN_Slot3_Append)(void *, void *, DWORD, DWORD *);
typedef HRESULT (WINAPI *PFN_Slot3_EndCreate)(void *, void *, DWORD *, void **);
typedef HRESULT (WINAPI *PFN_Slot7_BeginCreate)(
    void *, void *, const WCHAR *, DWORD, void *, void **, void *, void *
);

static const GUID kIidUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID kIidMfAttributes = {
    0x2cd2d921u, 0xc447u, 0x44a7u,
    { 0xa1u, 0x3cu, 0x4au, 0xdau, 0xbfu, 0xc2u, 0x47u, 0xe3u }
};
static const GUID kIidMfCollection = {
    0x5bc8a76bu, 0x869au, 0x46a3u,
    { 0x9bu, 0x03u, 0xfau, 0x21u, 0x8au, 0x66u, 0xaeu, 0xbeu }
};
static const GUID kIidMfGetService = {
    0xfa993888u, 0x4383u, 0x415au,
    { 0xa9u, 0x30u, 0xddu, 0x47u, 0x2au, 0x8cu, 0xf6u, 0xf7u }
};
static const GUID kIidMfGetMultipleServiceProviders = {
    0x6ca60d7eu, 0xe98du, 0x4c2du,
    { 0xb2u, 0x5eu, 0xd4u, 0xb7u, 0xcfu, 0x39u, 0x41u, 0x85u }
};
static const GUID kIidMfAsyncCallback = {
    0xa27003cfu, 0x2354u, 0x4f2au,
    { 0x8du, 0x6au, 0xabu, 0x7cu, 0xffu, 0x15u, 0x43u, 0x7eu }
};
static const GUID kIidMfByteStreamHandler = {
    0xbb420aa4u, 0x765bu, 0x4a1fu,
    { 0x91u, 0xfeu, 0xd6u, 0xa8u, 0xa1u, 0x43u, 0x92u, 0x4cu }
};
static const GUID kIidMfMediaSource = {
    0x279a808du, 0xaec7u, 0x40c8u,
    { 0x9cu, 0x6bu, 0xa6u, 0xb4u, 0x92u, 0xc7u, 0x8au, 0x66u }
};
static const GUID kIidMfMediaSink = {
    0x6ef2a660u, 0x47c0u, 0x4666u,
    { 0xb1u, 0x3du, 0xcbu, 0xb7u, 0x17u, 0xf2u, 0xfau, 0x2cu }
};
static const GUID kIidMfPmpServer = {
    0x994e23afu, 0x1cc2u, 0x493cu,
    { 0xb9u, 0xfau, 0x46u, 0xf1u, 0xcbu, 0x04u, 0x0fu, 0xa4u }
};
static const GUID kMfPmpServerContext = {
    0x2f00c910u, 0xd2cfu, 0x4278u,
    { 0x8bu, 0x6au, 0xd0u, 0x77u, 0xfau, 0xc3u, 0xa2u, 0x5fu }
};
static const GUID kMfSessionServerContext = {
    0xafe5b291u, 0x50fau, 0x46e8u,
    { 0xb9u, 0xbeu, 0x0cu, 0x0cu, 0x3cu, 0xe4u, 0xb3u, 0xa5u }
};
static const GUID kMfSamiService = {
    0x49a89ae7u, 0xb4d9u, 0x4ef2u,
    { 0xaau, 0x5cu, 0xf6u, 0x5au, 0x3eu, 0x05u, 0xaeu, 0x4eu }
};
static const GUID kIidMfSamiStyle = {
    0xa7e025ddu, 0x5303u, 0x4a62u,
    { 0x89u, 0xd6u, 0xe7u, 0x47u, 0xe1u, 0xefu, 0xacu, 0x73u }
};
static const GUID kMrVideoRenderService = {
    0x1092a86cu, 0xab1au, 0x459au,
    { 0xa3u, 0x36u, 0x83u, 0x1fu, 0xbcu, 0x4du, 0x11u, 0xffu }
};
static const GUID kIidMfVideoDisplayControl = {
    0xa490b1e4u, 0xab84u, 0x4d31u,
    { 0xa1u, 0xb2u, 0x18u, 0x1eu, 0x03u, 0xb1u, 0x07u, 0x7au }
};
static const GUID kMfTopoNodeSource = {
    0x835c58ecu, 0xe075u, 0x4bc7u,
    { 0xbcu, 0xbau, 0x4du, 0xe0u, 0x00u, 0xdfu, 0x9au, 0xe6u }
};
static const GUID kMfTopoNodePd = {
    0x835c58edu, 0xe075u, 0x4bc7u,
    { 0xbcu, 0xbau, 0x4du, 0xe0u, 0x00u, 0xdfu, 0x9au, 0xe6u }
};
static const GUID kMfTopoNodeSd = {
    0x835c58eeu, 0xe075u, 0x4bc7u,
    { 0xbcu, 0xbau, 0x4du, 0xe0u, 0x00u, 0xdfu, 0x9au, 0xe6u }
};
static const GUID kSvcCustom = {
    0xb4e2a101u, 0x1182u, 0x4a90u,
    { 0x8cu, 0x3eu, 0x12u, 0x34u, 0x56u, 0x78u, 0x90u, 0xabu }
};
static const GUID kSvcOther = {
    0xb4e2a102u, 0x1182u, 0x4a90u,
    { 0x8cu, 0x3eu, 0x12u, 0x34u, 0x56u, 0x78u, 0x90u, 0xabu }
};
static const GUID kIidCustom = {
    0xc5f3b201u, 0x1182u, 0x4a90u,
    { 0x8cu, 0x3eu, 0xabu, 0xcdu, 0xefu, 0x01u, 0x23u, 0x45u }
};

static int guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

static void *vslot(void *obj, size_t idx) {
    void **vtbl = *(void ***)obj;
    return vtbl[idx];
}

static HRESULT call_qi(void *obj, const GUID *iid, void **out) {
    return ((PFN_QI)vslot(obj, 0))(obj, iid, out);
}

static ULONG call_addref(void *obj) {
    return ((PFN_AddRef)vslot(obj, 1))(obj);
}

static ULONG call_release(void *obj) {
    return ((PFN_Release)vslot(obj, 2))(obj);
}

static PFN_MFCreateCollection g_pMFCreateCollection = NULL;
static PFN_MFGetMultipleServiceProviders g_pMFGetMultiple = NULL;

// --- Guest leaf IUnknown object ---
typedef struct {
    void **lpVtbl;
    volatile LONG refs;
    DWORD tag;
} GuestLeaf;

static HRESULT WINAPI gleaf_qi(void *this_, const GUID *riid, void **ppv) {
    GuestLeaf *self = (GuestLeaf *)this_;
    if (!ppv || !riid) return HR_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &kIidUnknown) || guid_eq(riid, &kIidCustom)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI gleaf_addref(void *this_) {
    return (ULONG)InterlockedIncrement(&((GuestLeaf *)this_)->refs);
}

static ULONG WINAPI gleaf_release(void *this_) {
    return (ULONG)InterlockedDecrement(&((GuestLeaf *)this_)->refs);
}

static void *g_leaf_vtbl[3] = {
    (void *)gleaf_qi,
    (void *)gleaf_addref,
    (void *)gleaf_release,
};

// --- Guest IMFGetService-only object (4 slots) ---
typedef struct {
    void **lpVtbl;
    volatile LONG refs;
    volatile LONG get_service_calls;
    GuestLeaf *leaf;
} GuestSingle;

static HRESULT WINAPI gsingle_qi(void *this_, const GUID *riid, void **ppv) {
    GuestSingle *self = (GuestSingle *)this_;
    if (!ppv || !riid) return HR_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &kIidUnknown) || guid_eq(riid, &kIidMfGetService)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI gsingle_addref(void *this_) {
    return (ULONG)InterlockedIncrement(&((GuestSingle *)this_)->refs);
}

static ULONG WINAPI gsingle_release(void *this_) {
    return (ULONG)InterlockedDecrement(&((GuestSingle *)this_)->refs);
}

static HRESULT WINAPI gsingle_get_service(void *this_, const GUID *svc, const GUID *iid, void **ppv) {
    GuestSingle *self = (GuestSingle *)this_;
    InterlockedIncrement(&self->get_service_calls);
    if (!ppv || !svc || !iid) return HR_POINTER;
    *ppv = NULL;
    if (!guid_eq(svc, &kSvcCustom)) return HR_MF_UNSUPPORTED_SERVICE;
    return call_qi(self->leaf, iid, ppv);
}

static void *g_single_vtbl[4] = {
    (void *)gsingle_qi,
    (void *)gsingle_addref,
    (void *)gsingle_release,
    (void *)gsingle_get_service,
};

// --- Guest IMFGetMultipleServiceProviders object (5 slots) ---
typedef struct {
    void **lpVtbl;
    volatile LONG refs;
    volatile LONG multi_calls;
    GUID last_svc;
    GUID last_iid;
    GuestLeaf *leaves[2];
    void *reenter_target;
} GuestMulti;

static HRESULT WINAPI gmulti_qi(void *this_, const GUID *riid, void **ppv) {
    GuestMulti *self = (GuestMulti *)this_;
    if (!ppv || !riid) return HR_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &kIidUnknown) ||
        guid_eq(riid, &kIidMfGetService) ||
        guid_eq(riid, &kIidMfGetMultipleServiceProviders)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI gmulti_addref(void *this_) {
    return (ULONG)InterlockedIncrement(&((GuestMulti *)this_)->refs);
}

static ULONG WINAPI gmulti_release(void *this_) {
    return (ULONG)InterlockedDecrement(&((GuestMulti *)this_)->refs);
}

static HRESULT WINAPI gmulti_get_service(void *this_, const GUID *svc, const GUID *iid, void **ppv) {
    GuestMulti *self = (GuestMulti *)this_;
    if (!ppv || !svc || !iid) return HR_POINTER;
    *ppv = NULL;
    if (!guid_eq(svc, &kSvcCustom) || !self->leaves[0]) return HR_MF_UNSUPPORTED_SERVICE;
    return call_qi(self->leaves[0], iid, ppv);
}

static HRESULT WINAPI gmulti_get_multiple(void *this_, const GUID *svc, const GUID *iid, void **ppv) {
    GuestMulti *self = (GuestMulti *)this_;
    InterlockedIncrement(&self->multi_calls);
    if (!ppv || !svc || !iid) return HR_POINTER;
    self->last_svc = *svc;
    self->last_iid = *iid;
    *ppv = NULL;

    if (self->reenter_target != NULL) {
        return g_pMFGetMultiple(self->reenter_target, svc, iid, ppv);
    }
    if (!guid_eq(svc, &kSvcCustom)) {
        return HR_MF_UNSUPPORTED_SERVICE;
    }
    void *coll = NULL;
    HRESULT hr = g_pMFCreateCollection(&coll);
    if (hr < 0) return hr;
    DWORD added = 0;
    for (int i = 0; i < 2; i++) {
        if (!self->leaves[i]) continue;
        void *iface = NULL;
        if (call_qi(self->leaves[i], iid, &iface) == HR_OK && iface != NULL) {
            HRESULT ahr = ((PFN_Slot1_Obj)vslot(coll, 5))(coll, iface);
            call_release(iface);
            if (ahr < 0) {
                call_release(coll);
                return ahr;
            }
            added++;
        }
    }
    if (added == 0) {
        call_release(coll);
        return HR_NOINTERFACE;
    }
    *ppv = coll;
    return HR_OK;
}

static void *g_multi_vtbl[5] = {
    (void *)gmulti_qi,
    (void *)gmulti_addref,
    (void *)gmulti_release,
    (void *)gmulti_get_service,
    (void *)gmulti_get_multiple,
};

// --- Buggy QI guest objects (non-conforming COM edge cases) ---
typedef struct {
    void **lpVtbl;
    volatile LONG refs;
    int mode; // 0 = fail QI with non-null ppv; 1 = S_OK + NULL; 2 = S_OK + NULL slot 4
} GuestBuggy;

static void *g_buggy_vtbl[5];

static HRESULT WINAPI gbuggy_qi(void *this_, const GUID *riid, void **ppv) {
    (void)riid;
    GuestBuggy *self = (GuestBuggy *)this_;
    if (self->mode == 0) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return HR_NOINTERFACE;
    }
    if (self->mode == 1) {
        *ppv = NULL;
        return HR_OK;
    }
    InterlockedIncrement(&self->refs);
    *ppv = self;
    return HR_OK;
}

static ULONG WINAPI gbuggy_addref(void *this_) {
    return (ULONG)InterlockedIncrement(&((GuestBuggy *)this_)->refs);
}

static ULONG WINAPI gbuggy_release(void *this_) {
    return (ULONG)InterlockedDecrement(&((GuestBuggy *)this_)->refs);
}

// --- Async callback for in-memory SAMI source creation ---
typedef struct {
    void **lpVtbl;
    volatile LONG refs;
    HANDLE ev;
    void *result;
} SamiCb;

static HRESULT WINAPI samicb_qi(void *this_, const GUID *riid, void **ppv) {
    SamiCb *self = (SamiCb *)this_;
    if (!ppv || !riid) return HR_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &kIidUnknown) || guid_eq(riid, &kIidMfAsyncCallback)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI samicb_addref(void *this_) {
    return (ULONG)InterlockedIncrement(&((SamiCb *)this_)->refs);
}

static ULONG WINAPI samicb_release(void *this_) {
    return (ULONG)InterlockedDecrement(&((SamiCb *)this_)->refs);
}

static HRESULT WINAPI samicb_get_params(void *this_, DWORD *flags, DWORD *queue) {
    (void)this_;
    if (flags) *flags = 0;
    if (queue) *queue = 0;
    return HR_OK;
}

static HRESULT WINAPI samicb_invoke(void *this_, void *res) {
    SamiCb *self = (SamiCb *)this_;
    if (res) call_addref(res);
    self->result = res;
    SetEvent(self->ev);
    return HR_OK;
}

static void *g_samicb_vtbl[5] = {
    (void *)samicb_qi,
    (void *)samicb_addref,
    (void *)samicb_release,
    (void *)samicb_get_params,
    (void *)samicb_invoke,
};

static void *create_live_sami_source(
    PFN_CreateStreamOnHGlobal pCreateStreamOnHGlobal,
    PFN_MFCreateMFByteStreamOnStream pMFCreateMFByteStreamOnStream,
    PFN_MFCreateSAMIByteStreamPlugin pMFCreateSAMIByteStreamPlugin,
    const char *doc
) {
    void *mem = NULL;
    if (pCreateStreamOnHGlobal(NULL, TRUE, &mem) != HR_OK || !mem) return NULL;
    void *bs = NULL;
    if (pMFCreateMFByteStreamOnStream(mem, &bs) != HR_OK || !bs) {
        call_release(mem);
        return NULL;
    }
    DWORD written = 0;
    DWORD len = (DWORD)strlen(doc);
    if (((PFN_Slot3_Write)vslot(bs, 12))(bs, (const BYTE *)doc, len, &written) != HR_OK ||
        written != len ||
        ((PFN_Slot1_U64)vslot(bs, 7))(bs, 0ULL) != HR_OK) {
        call_release(bs);
        call_release(mem);
        return NULL;
    }
    void *plugin = NULL;
    if (pMFCreateSAMIByteStreamPlugin(&kIidMfByteStreamHandler, &plugin) != HR_OK || !plugin) {
        call_release(bs);
        call_release(mem);
        return NULL;
    }
    SamiCb cb;
    memset(&cb, 0, sizeof(cb));
    cb.lpVtbl = g_samicb_vtbl;
    cb.refs = 1;
    cb.ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!cb.ev) {
        call_release(plugin);
        call_release(bs);
        call_release(mem);
        return NULL;
    }
    void *cookie = NULL;
    HRESULT hr = ((PFN_Slot7_BeginCreate)vslot(plugin, 3))(
        plugin, bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL, NULL, &cookie, &cb, NULL
    );
    void *source = NULL;
    if (hr == HR_OK && WaitForSingleObject(cb.ev, 5000u) == WAIT_OBJECT_0 && cb.result != NULL) {
        DWORD obj_type = 99u;
        if (((PFN_Slot3_EndCreate)vslot(plugin, 4))(plugin, cb.result, &obj_type, &source) != HR_OK ||
            obj_type != MF_OBJECT_MEDIASOURCE_VAL) {
            if (source) {
                call_release(source);
                source = NULL;
            }
        }
    }
    if (cb.result) call_release(cb.result);
    if (cookie) call_release(cookie);
    CloseHandle(cb.ev);
    call_release(plugin);
    call_release(bs);
    call_release(mem);
    return source;
}

int main(void) {
    HMODULE mf = LoadLibraryA("mf.dll");
    HMODULE mfplat = LoadLibraryA("mfplat.dll");
    HMODULE ole32 = LoadLibraryA("ole32.dll");
    CHECK(mf != NULL && mfplat != NULL && ole32 != NULL);
    CHECK(is_port_builtin(mf) && is_port_builtin(mfplat) && is_port_builtin(ole32));

    BIND(mf, PFN_MFGetMultipleServiceProviders, MFGetMultipleServiceProviders);
    BIND(mf, PFN_MFGetService, MFGetService);
    BIND(mf, PFN_MFCreateMediaSession, MFCreateMediaSession);
    BIND(mf, PFN_MFCreatePMPServer, MFCreatePMPServer);
    BIND(mf, PFN_MFCreatePMPMediaSession, MFCreatePMPMediaSession);
    BIND(mf, PFN_MFCreateSequencerSource, MFCreateSequencerSource);
    BIND(mf, PFN_MFCreateTopology, MFCreateTopology);
    BIND(mf, PFN_MFCreateTopologyNode, MFCreateTopologyNode);
    BIND(mf, PFN_MFCreateVideoRenderer, MFCreateVideoRenderer);
    BIND(mf, PFN_MFCreateSAMIByteStreamPlugin, MFCreateSAMIByteStreamPlugin);

    BIND(mfplat, PFN_MFStartup, MFStartup);
    BIND(mfplat, PFN_MFShutdown, MFShutdown);
    BIND(mfplat, PFN_MFCreateAttributes, MFCreateAttributes);
    BIND(mfplat, PFN_MFCreateCollection, MFCreateCollection);
    BIND(mfplat, PFN_MFCreateMFByteStreamOnStream, MFCreateMFByteStreamOnStream);
    BIND(ole32, PFN_CreateStreamOnHGlobal, CreateStreamOnHGlobal);

    g_pMFCreateCollection = pMFCreateCollection;
    g_pMFGetMultiple = pMFGetMultipleServiceProviders;
    CHECK(pMFStartup(MF_VERSION_VAL, 0u) == HR_OK);

    void *noaccess = VirtualAlloc(NULL, 0x4000u, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
    void *ro_page = VirtualAlloc(NULL, 0x4000u, MEM_RESERVE | MEM_COMMIT, PAGE_READONLY);
    CHECK(noaccess != NULL && ro_page != NULL);

    GuestLeaf leaf1 = { g_leaf_vtbl, 1, 101u };
    GuestLeaf leaf2 = { g_leaf_vtbl, 1, 202u };
    GuestSingle single = { g_single_vtbl, 1, 0, &leaf1 };

    // 1. Negative parameter, memory safety, and non-IMFGetMultipleServiceProviders tests.
    void *sentinel = (void *)(uintptr_t)0xCAFEBABEu;
    void *out = sentinel;
    CHECK(pMFGetMultipleServiceProviders(NULL, &kSvcCustom, &kIidCustom, &out) == HR_POINTER);
    CHECK(out == sentinel);
    CHECK(pMFGetMultipleServiceProviders(&leaf1, &kSvcCustom, &kIidCustom, NULL) == HR_POINTER);
    CHECK(pMFGetMultipleServiceProviders(&leaf1, NULL, &kIidCustom, &out) == HR_POINTER);
    CHECK(pMFGetMultipleServiceProviders(&leaf1, &kSvcCustom, NULL, &out) == HR_POINTER);
    CHECK(pMFGetMultipleServiceProviders(noaccess, &kSvcCustom, &kIidCustom, &out) == HR_POINTER);
    CHECK(pMFGetMultipleServiceProviders(&leaf1, (const GUID *)noaccess, &kIidCustom, &out) == HR_POINTER);
    CHECK(pMFGetMultipleServiceProviders(&leaf1, &kSvcCustom, (const GUID *)noaccess, &out) == HR_POINTER);
    CHECK(pMFGetMultipleServiceProviders(&leaf1, &kSvcCustom, &kIidCustom, (void **)ro_page) == HR_POINTER);

    // Non-executable vtable must be rejected safely without executing data.
    void *bad_vtbl[5] = { ro_page, ro_page, ro_page, ro_page, ro_page };
    struct { void **lpVtbl; } bad_obj = { bad_vtbl };
    CHECK(pMFGetMultipleServiceProviders(&bad_obj, &kSvcCustom, &kIidCustom, &out) == HR_POINTER);

    // Plain IUnknown and IMFGetService-only objects return E_NOINTERFACE without touching *ppvObjects.
    CHECK(pMFGetMultipleServiceProviders(&leaf1, &kSvcCustom, &kIidCustom, &out) == HR_NOINTERFACE);
    CHECK(out == sentinel);
    CHECK(pMFGetMultipleServiceProviders(&single, &kSvcCustom, &kIidCustom, &out) == HR_NOINTERFACE);
    CHECK(out == sentinel);
    CHECK(single.get_service_calls == 0);
    // Sanity-check MFGetService works on the same IMFGetService-only object.
    void *single_svc = NULL;
    CHECK(pMFGetService(&single, &kSvcCustom, &kIidCustom, &single_svc) == HR_OK);
    CHECK(single_svc == &leaf1 && single.get_service_calls == 1);
    call_release(single_svc);

    // Buggy QI edge cases:
    g_buggy_vtbl[0] = (void *)gbuggy_qi;
    g_buggy_vtbl[1] = (void *)gbuggy_addref;
    g_buggy_vtbl[2] = (void *)gbuggy_release;
    g_buggy_vtbl[3] = NULL;
    g_buggy_vtbl[4] = NULL;
    GuestBuggy b0 = { g_buggy_vtbl, 1, 0 };
    GuestBuggy b1 = { g_buggy_vtbl, 1, 1 };
    GuestBuggy b2 = { g_buggy_vtbl, 1, 2 };
    CHECK(pMFGetMultipleServiceProviders(&b0, &kSvcCustom, &kIidCustom, &out) == HR_NOINTERFACE);
    CHECK(b0.refs == 1);
    CHECK(pMFGetMultipleServiceProviders(&b1, &kSvcCustom, &kIidCustom, &out) == HR_POINTER);
    CHECK(b1.refs == 1);
    CHECK(pMFGetMultipleServiceProviders(&b2, &kSvcCustom, &kIidCustom, &out) == HR_NOTIMPL);
    CHECK(b2.refs == 1);

    // 2. Positive custom Win64 guest IMFGetMultipleServiceProviders dispatch, unaligned, aliased, reentrant.
    GuestMulti multi;
    memset(&multi, 0, sizeof(multi));
    multi.lpVtbl = g_multi_vtbl;
    multi.refs = 1;
    multi.leaves[0] = &leaf1;
    multi.leaves[1] = &leaf2;

    uint8_t u_svc[18], u_iid[18], u_out[10];
    memset(u_svc, 0xAA, sizeof(u_svc));
    memset(u_iid, 0xBB, sizeof(u_iid));
    memset(u_out, 0x55, sizeof(u_out));
    memcpy(u_svc + 1, &kSvcCustom, sizeof(GUID));
    memcpy(u_iid + 1, &kIidCustom, sizeof(GUID));
    CHECK(pMFGetMultipleServiceProviders(
        &multi,
        (const GUID *)(u_svc + 1),
        (const GUID *)(u_iid + 1),
        (void **)(u_out + 1)
    ) == HR_OK);
    CHECK(u_out[0] == 0x55 && u_out[9] == 0x55);
    CHECK(guid_eq(&multi.last_svc, &kSvcCustom) && guid_eq(&multi.last_iid, &kIidCustom));
    CHECK(multi.refs == 1 && multi.multi_calls == 1);

    void *coll = NULL;
    memcpy(&coll, u_out + 1, sizeof(coll));
    CHECK(coll != NULL);
    DWORD count = 0;
    CHECK(((PFN_Slot1_U32Ptr)vslot(coll, 3))(coll, &count) == HR_OK && count == 2u);
    void *e0 = NULL, *e1 = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vslot(coll, 4))(coll, 0u, &e0) == HR_OK && e0 == &leaf1);
    CHECK(((PFN_Slot2_U32Ptr)vslot(coll, 4))(coll, 1u, &e1) == HR_OK && e1 == &leaf2);
    call_release(e0);
    call_release(e1);
    call_release(coll);
    CHECK(leaf1.refs == 1 && leaf2.refs == 1);

    // Aliasing: guidService == ppvObjects and riid == ppvObjects.
    uint8_t alias_svc[sizeof(GUID)];
    memcpy(alias_svc, &kSvcCustom, sizeof(GUID));
    CHECK(pMFGetMultipleServiceProviders(
        &multi, (const GUID *)alias_svc, &kIidCustom, (void **)alias_svc
    ) == HR_OK);
    void *acoll = NULL;
    memcpy(&acoll, alias_svc, sizeof(acoll));
    CHECK(acoll != NULL);
    call_release(acoll);

    uint8_t alias_iid[sizeof(GUID)];
    memcpy(alias_iid, &kIidCustom, sizeof(GUID));
    CHECK(pMFGetMultipleServiceProviders(
        &multi, &kSvcCustom, (const GUID *)alias_iid, (void **)alias_iid
    ) == HR_OK);
    memcpy(&acoll, alias_iid, sizeof(acoll));
    CHECK(acoll != NULL);
    call_release(acoll);

    // Reentrant Win64 callback (nested MFGetMultipleServiceProviders).
    GuestMulti outer;
    memset(&outer, 0, sizeof(outer));
    outer.lpVtbl = g_multi_vtbl;
    outer.refs = 1;
    outer.reenter_target = &multi;
    void *rcoll = NULL;
    CHECK(pMFGetMultipleServiceProviders(&outer, &kSvcCustom, &kIidCustom, &rcoll) == HR_OK);
    CHECK(rcoll != NULL && outer.refs == 1 && multi.refs == 1);
    call_release(rcoll);

    // Error propagation from slot 4 preserves refcount balance.
    out = sentinel;
    CHECK(pMFGetMultipleServiceProviders(&multi, &kSvcOther, &kIidCustom, &out) == HR_MF_UNSUPPORTED_SERVICE);
    CHECK(out == NULL && multi.refs == 1);

    // 3. Live PMP MediaSession consumer + private pinned IMFCollection verification.
    void *pmp_srv = NULL;
    CHECK(pMFCreatePMPServer(MFPMPSESSION_IN_PROCESS_VAL, &pmp_srv) == HR_OK && pmp_srv != NULL);
    void *cfg = NULL;
    CHECK(pMFCreateAttributes(&cfg, 1u) == HR_OK && cfg != NULL);
    CHECK(((PFN_Slot2_GuidObj)vslot(cfg, 27))(cfg, &kMfSessionServerContext, pmp_srv) == HR_OK);
    void *pmp_sess = NULL, *enabler = (void *)(uintptr_t)1u;
    CHECK(pMFCreatePMPMediaSession(MFPMPSESSION_IN_PROCESS_VAL, cfg, &pmp_sess, &enabler) == HR_OK);
    CHECK(pmp_sess != NULL && enabler == NULL);

    // Canonical COM identity across IUnknown, IMFGetService, IMFGetMultipleServiceProviders.
    void *u_sess = NULL, *gs_sess = NULL, *gm_sess = NULL, *u_from_gm = NULL;
    CHECK(call_qi(pmp_sess, &kIidUnknown, &u_sess) == HR_OK);
    CHECK(call_qi(pmp_sess, &kIidMfGetService, &gs_sess) == HR_OK);
    CHECK(call_qi(pmp_sess, &kIidMfGetMultipleServiceProviders, &gm_sess) == HR_OK);
    CHECK(call_qi(gm_sess, &kIidUnknown, &u_from_gm) == HR_OK && u_from_gm == u_sess);
    call_release(u_from_gm);
    call_release(gm_sess);
    call_release(gs_sess);
    call_release(u_sess);

    void *pmp_coll = NULL;
    CHECK(pMFGetMultipleServiceProviders(
        pmp_sess, &kMfPmpServerContext, &kIidMfPmpServer, &pmp_coll
    ) == HR_OK && pmp_coll != NULL);
    count = 0;
    CHECK(((PFN_Slot1_U32Ptr)vslot(pmp_coll, 3))(pmp_coll, &count) == HR_OK && count == 1u);
    void *got_srv = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vslot(pmp_coll, 4))(pmp_coll, 0u, &got_srv) == HR_OK);
    CHECK(got_srv == pmp_srv);
    call_release(got_srv);

    // Verify private pinned IMFCollection identity, header overlap protection, sparse ops, bounds, forgery rejection.
    void *c_unk = NULL, *c_icoll = NULL, *c_bad = sentinel;
    CHECK(call_qi(pmp_coll, &kIidUnknown, &c_unk) == HR_OK && c_unk == pmp_coll);
    CHECK(call_qi(pmp_coll, &kIidMfCollection, &c_icoll) == HR_OK && c_icoll == pmp_coll);
    CHECK(call_qi(pmp_coll, &kIidCustom, &c_bad) == HR_NOINTERFACE && c_bad == NULL);
    CHECK(((PFN_Slot1_U32Ptr)vslot(pmp_coll, 3))(pmp_coll, (DWORD *)pmp_coll) == HR_POINTER);
    CHECK(((PFN_Slot2_U32Obj)vslot(pmp_coll, 7))(pmp_coll, 2u, &leaf1) == HR_OK);
    CHECK(((PFN_Slot1_U32Ptr)vslot(pmp_coll, 3))(pmp_coll, &count) == HR_OK && count == 3u);
    void *gap = sentinel;
    CHECK(((PFN_Slot2_U32Ptr)vslot(pmp_coll, 4))(pmp_coll, 1u, &gap) == HR_UNEXPECTED && gap == NULL);
    CHECK(((PFN_Slot2_U32Ptr)vslot(pmp_coll, 4))(pmp_coll, 99u, &gap) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_U32Obj)vslot(pmp_coll, 7))(pmp_coll, 4096u, &leaf1) == HR_OUTOFMEMORY);
    void *rem = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vslot(pmp_coll, 6))(pmp_coll, 2u, &rem) == HR_OK && rem == &leaf1);
    call_release(rem);
    CHECK(((PFN_Slot0)vslot(pmp_coll, 8))(pmp_coll) == HR_OK);

    // Forged private collection header using real collection vtable must be rejected.
    struct { void **lpVtbl; } forged_coll = { *(void ***)pmp_coll };
    CHECK(call_addref(&forged_coll) == 0u);
    CHECK(call_release(&forged_coll) == 0u);
    CHECK(((PFN_Slot1_U32Ptr)vslot(&forged_coll, 3))(&forged_coll, &count) == HR_INVALIDARG);

    call_release(c_icoll);
    call_release(c_unk);
    call_release(pmp_coll);
    CHECK(leaf1.refs == 1);

    // Wrong IID / unknown service / Shutdown on PMP session.
    void *bad_coll = sentinel;
    CHECK(pMFGetMultipleServiceProviders(
        pmp_sess, &kMfPmpServerContext, &kIidMfAttributes, &bad_coll
    ) == HR_NOINTERFACE && bad_coll == NULL);
    bad_coll = sentinel;
    CHECK(pMFGetMultipleServiceProviders(
        pmp_sess, &kSvcOther, &kIidMfPmpServer, &bad_coll
    ) == HR_MF_UNSUPPORTED_SERVICE && bad_coll == NULL);
    CHECK(((PFN_Slot0)vslot(pmp_sess, 13))(pmp_sess) == HR_OK);
    bad_coll = sentinel;
    CHECK(pMFGetMultipleServiceProviders(
        pmp_sess, &kMfPmpServerContext, &kIidMfPmpServer, &bad_coll
    ) == HR_MF_SHUTDOWN && bad_coll == NULL);
    call_release(pmp_sess);
    call_release(cfg);
    call_release(pmp_srv);

    // 4. Live SequencerSource + MediaSession recursive multi-provider aggregation.
    void *seq = NULL;
    CHECK(pMFCreateSequencerSource(NULL, &seq) == HR_OK && seq != NULL);
    void *seq_u = NULL, *seq_gm = NULL, *seq_gm_u = NULL;
    CHECK(call_qi(seq, &kIidUnknown, &seq_u) == HR_OK);
    CHECK(call_qi(seq, &kIidMfGetMultipleServiceProviders, &seq_gm) == HR_OK);
    CHECK(call_qi(seq_gm, &kIidUnknown, &seq_gm_u) == HR_OK && seq_gm_u == seq_u);
    call_release(seq_gm_u);
    call_release(seq_gm);
    call_release(seq_u);

    bad_coll = sentinel;
    CHECK(pMFGetMultipleServiceProviders(
        seq, &kMfSamiService, &kIidMfSamiStyle, &bad_coll
    ) == HR_MF_UNSUPPORTED_SERVICE && bad_coll == NULL);

    void *sami1 = create_live_sami_source(
        pCreateStreamOnHGlobal, pMFCreateMFByteStreamOnStream, pMFCreateSAMIByteStreamPlugin,
        "<SAMI><HEAD><STYLE TYPE=\"text/css\">.ENUSCC { Name: A; lang: en-US; }</STYLE></HEAD>"
        "<BODY><SYNC Start=1000><P Class=ENUSCC>One</P></SYNC></BODY></SAMI>"
    );
    void *sami2 = create_live_sami_source(
        pCreateStreamOnHGlobal, pMFCreateMFByteStreamOnStream, pMFCreateSAMIByteStreamPlugin,
        "<SAMI><HEAD><STYLE TYPE=\"text/css\">.ENUSCC { Name: B; lang: en-US; }</STYLE></HEAD>"
        "<BODY><SYNC Start=1000><P Class=ENUSCC>Two</P></SYNC></BODY></SAMI>"
    );
    CHECK(sami1 != NULL && sami2 != NULL);

    void *seq_topo = NULL;
    CHECK(pMFCreateTopology(&seq_topo) == HR_OK && seq_topo != NULL);
    void *samis[2] = { sami1, sami2 };
    for (int i = 0; i < 2; i++) {
        void *snode = NULL, *pd = NULL, *sd = NULL;
        BOOL sel = FALSE;
        CHECK(pMFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_VAL, &snode) == HR_OK);
        CHECK(((PFN_Slot1_Ptr)vslot(samis[i], 8))(samis[i], &pd) == HR_OK);
        CHECK(((PFN_Slot3_GetSd)vslot(pd, 34))(pd, 0u, &sel, &sd) == HR_OK);
        CHECK(((PFN_Slot2_GuidObj)vslot(snode, 27))(snode, &kMfTopoNodeSource, samis[i]) == HR_OK);
        CHECK(((PFN_Slot2_GuidObj)vslot(snode, 27))(snode, &kMfTopoNodePd, pd) == HR_OK);
        CHECK(((PFN_Slot2_GuidObj)vslot(snode, 27))(snode, &kMfTopoNodeSd, sd) == HR_OK);
        CHECK(((PFN_Slot1_Obj)vslot(seq_topo, 34))(seq_topo, snode) == HR_OK);
        call_release(sd);
        call_release(pd);
        call_release(snode);
    }
    DWORD seg_id = 0;
    CHECK(((PFN_Slot3_Append)vslot(seq, 3))(seq, seq_topo, 1u, &seg_id) == HR_OK);
    call_release(seq_topo);

    void *seq_coll = NULL;
    CHECK(pMFGetMultipleServiceProviders(
        seq, &kMfSamiService, &kIidMfSamiStyle, &seq_coll
    ) == HR_OK && seq_coll != NULL);
    count = 0;
    CHECK(((PFN_Slot1_U32Ptr)vslot(seq_coll, 3))(seq_coll, &count) == HR_OK && count == 2u);
    call_release(seq_coll);

    // MediaSession wrapping Sequencer + 2 EVR Video Renderers.
    void *sess = NULL, *vr1 = NULL, *vr2 = NULL, *seq_media = NULL, *seq_pd = NULL, *sess_topo = NULL;
    CHECK(pMFCreateMediaSession(NULL, &sess) == HR_OK);
    CHECK(pMFCreateVideoRenderer(&kIidMfMediaSink, &vr1) == HR_OK);
    CHECK(pMFCreateVideoRenderer(&kIidMfMediaSink, &vr2) == HR_OK);
    CHECK(call_qi(seq, &kIidMfMediaSource, &seq_media) == HR_OK);
    CHECK(((PFN_Slot1_Ptr)vslot(seq_media, 8))(seq_media, &seq_pd) == HR_OK);
    CHECK(pMFCreateTopology(&sess_topo) == HR_OK);
    void *vrs[2] = { vr1, vr2 };
    for (DWORD i = 0; i < 2u; i++) {
        void *snode = NULL, *onode = NULL, *sd = NULL;
        BOOL sel = FALSE;
        CHECK(((PFN_Slot3_GetSd)vslot(seq_pd, 34))(seq_pd, i, &sel, &sd) == HR_OK);
        CHECK(pMFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_VAL, &snode) == HR_OK);
        CHECK(((PFN_Slot2_GuidObj)vslot(snode, 27))(snode, &kMfTopoNodeSource, seq_media) == HR_OK);
        CHECK(((PFN_Slot2_GuidObj)vslot(snode, 27))(snode, &kMfTopoNodePd, seq_pd) == HR_OK);
        CHECK(((PFN_Slot2_GuidObj)vslot(snode, 27))(snode, &kMfTopoNodeSd, sd) == HR_OK);
        CHECK(pMFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE_VAL, &onode) == HR_OK);
        CHECK(((PFN_Slot1_Obj)vslot(onode, 33))(onode, vrs[i]) == HR_OK);
        CHECK(((PFN_Slot3_Connect)vslot(snode, 40))(snode, 0u, onode, 0u) == HR_OK);
        CHECK(((PFN_Slot1_Obj)vslot(sess_topo, 34))(sess_topo, snode) == HR_OK);
        CHECK(((PFN_Slot1_Obj)vslot(sess_topo, 34))(sess_topo, onode) == HR_OK);
        call_release(sd);
        call_release(onode);
        call_release(snode);
    }
    CHECK(((PFN_Slot2_U32Obj)vslot(sess, 7))(sess, MFSESSION_SETTOPOLOGY_IMMED_VAL, sess_topo) == HR_OK);
    call_release(sess_topo);
    call_release(seq_pd);

    void *sess_sami = NULL;
    CHECK(pMFGetMultipleServiceProviders(
        sess, &kMfSamiService, &kIidMfSamiStyle, &sess_sami
    ) == HR_OK && sess_sami != NULL);
    count = 0;
    CHECK(((PFN_Slot1_U32Ptr)vslot(sess_sami, 3))(sess_sami, &count) == HR_OK && count == 2u);
    call_release(sess_sami);

    void *sess_vr = NULL;
    CHECK(pMFGetMultipleServiceProviders(
        sess, &kMrVideoRenderService, &kIidMfVideoDisplayControl, &sess_vr
    ) == HR_OK && sess_vr != NULL);
    count = 0;
    CHECK(((PFN_Slot1_U32Ptr)vslot(sess_vr, 3))(sess_vr, &count) == HR_OK && count == 2u);
    void *vdc0 = NULL, *vdc1 = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vslot(sess_vr, 4))(sess_vr, 0u, &vdc0) == HR_OK);
    CHECK(((PFN_Slot2_U32Ptr)vslot(sess_vr, 4))(sess_vr, 1u, &vdc1) == HR_OK);
    CHECK(vdc0 != NULL && vdc1 != NULL && vdc0 != vdc1);
    call_release(vdc0);
    call_release(vdc1);
    call_release(sess_vr);

    // Shutdown checks.
    CHECK(((PFN_Slot0)vslot(sess, 13))(sess) == HR_OK);
    bad_coll = sentinel;
    CHECK(pMFGetMultipleServiceProviders(
        sess, &kMrVideoRenderService, &kIidMfVideoDisplayControl, &bad_coll
    ) == HR_MF_SHUTDOWN && bad_coll == NULL);
    CHECK(((PFN_Slot0)vslot(seq_media, 12))(seq_media) == HR_OK);
    bad_coll = sentinel;
    CHECK(pMFGetMultipleServiceProviders(
        seq, &kMfSamiService, &kIidMfSamiStyle, &bad_coll
    ) == HR_MF_SHUTDOWN && bad_coll == NULL);

    ((PFN_Slot0)vslot(sami1, 12))(sami1);
    ((PFN_Slot0)vslot(sami2, 12))(sami2);
    call_release(vr1);
    call_release(vr2);
    call_release(sess);
    call_release(seq_media);
    call_release(seq);
    call_release(sami1);
    call_release(sami2);

    CHECK(VirtualFree(noaccess, 0u, MEM_RELEASE) != 0);
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE) != 0);
    CHECK(pMFShutdown() == HR_OK);
    puts("PASS zero_mf182");
    return 0;
}
