// Dynamic Win64 guest test for retail-verified mf.dll!MFCreateMediaProcessor
// (ord #44 -> MFCORE.MFCreateMediaProcessor ord #25, RVA 0x62f40 in mfcore.dll
// 10.0.22621.382 / 0xce090 in 10.0.26100.9818).
//
// Exercises:
//   - Dynamic resolution from mf.dll, NULL/guard-page/unaligned factory checks
//   - Canonical 5-interface COM identity (IMFMediaProcessor[Ex], IMFGetService /
//     IMFGetMultipleServiceProviders, IMFRateSupport, IMFRateControl,
//     IMFTopologyNodeAttributeEditor), QI aliasing & COM-header overlap refusal
//   - Pre-topology retail error & event contracts, including Begin/EndGetEvent
//     null-before-shutdown (E_INVALIDARG) and callback/result vtable slot checks
//   - Unsupported graph rejection (transform node -> MF_E_TOPO_UNSUPPORTED,
//     missing edge -> MF_E_TOPO_CANNOT_CONNECT)
//   - Direct local in-memory LPCM pipeline (MFCreateLPCMByteStreamPlugin source ->
//     output node, zero external media):
//       * SetQualityManager + SetTopology (MESessionNotifyPresentationTime +
//         MEMediaProcessorTopologySet)
//       * GetCharacteristics, MFGetService, MFGetMultipleServiceProviders
//       * IMFTopologyNodeAttributeEditor::UpdateNodeAttributes (40-byte struct,
//         MF_TOPONODE_MEDIASTOP applied only to connected source node, output
//         node skipped, guard-page & mismatched TopoId rejection)
//       * HandleStreamSinkFormatInvalidated (succeeds on missing attr/topology,
//         verifies connected source otherwise)
//       * IMFRateSupport / IMFRateControl real Win64 XMM2 float ABI
//       * Start -> MENewStream + MESourceStarted (preserving VT_I8) ->
//         RequestSample -> MEMediaSample (verified BE->LE byte-swapped PCM) ->
//         MEEndOfStream + MEEndOfPresentation -> 0xC00D36F2 on EOS/Paused/Stopped
//       * Re-Start with VT_I8 seek -> MEUpdatedStream + MESourceStarted(VT_I8)
//         -> tail byte-swapped PCM verification
//       * ForceEndTopology stream retirement
//   - Re-entrant guest IMFQualityManager::NotifyTopology -> Shutdown() safety
//   - Platform MFShutdown generation-bound retirement across fresh MFStartup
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

#define PAGE_STRIDE                      0x4000u
#define MF_VERSION_VAL                   0x00020070u
#define MF_RESOLUTION_MEDIASOURCE_VAL    0x00000001u
#define MF_OBJECT_MEDIASOURCE_VAL        0u
#define MF_TOPOLOGY_OUTPUT_NODE_VAL      0u
#define MF_TOPOLOGY_SOURCESTREAM_VAL     1u
#define MF_TOPOLOGY_TRANSFORM_VAL        2u
#define MF_EVENT_FLAG_NO_WAIT_VAL        0x00000001u
#define MF_ATTRIBUTE_UINT64_VAL          21u
#define MFRATE_FORWARD_VAL               0u
#define MFRATE_REVERSE_VAL               1u

#define VT_EMPTY_VAL                     0u
#define VT_R4_VAL                        4u
#define VT_UNKNOWN_VAL                   13u
#define VT_I8_VAL                        20u

#define ME_SESSION_NOTIFY_PRES_TIME      112u
#define ME_SOURCE_STARTED_VAL            201u
#define ME_NEW_STREAM_VAL                205u
#define ME_UPDATED_STREAM_VAL            206u
#define ME_SOURCE_STOPPED_VAL            207u
#define ME_SOURCE_PAUSED_VAL             209u
#define ME_END_OF_PRESENTATION_VAL       211u
#define ME_END_OF_STREAM_VAL             212u
#define ME_MEDIA_SAMPLE_VAL              213u
#define ME_SOURCE_RATE_CHANGED_VAL       217u
#define ME_MP_TOPOLOGY_SET_VAL           0x251du

#define HR_OK                            ((HRESULT)0x00000000L)
#define HR_NOINTERFACE                   ((HRESULT)0x80004002L)
#define HR_POINTER                       ((HRESULT)0x80004003L)
#define HR_FAIL                          ((HRESULT)0x80004005L)
#define HR_UNEXPECTED                    ((HRESULT)0x8000FFFFL)
#define HR_INVALIDARG                    ((HRESULT)0x80070057L)
#define HR_MF_INVALIDREQUEST             ((HRESULT)0xC00D36B2L)
#define HR_MF_UNSUPPORTED_SERVICE        ((HRESULT)0xC00D36BAL)
#define HR_MF_UNEXPECTED                 ((HRESULT)0xC00D36BBL)
#define HR_MF_NOT_FOUND                  ((HRESULT)0xC00D36D5L)
#define HR_MF_ATTRIBUTENOTFOUND          ((HRESULT)0xC00D36E6L)
#define HR_MF_MEDIAPROC_NOT_ACCEPTING    ((HRESULT)0xC00D36F2L)
#define HR_MF_NO_EVENTS_AVAILABLE        ((HRESULT)0xC00D3E80L)
#define HR_MF_INVALID_STATE_TRANSITION   ((HRESULT)0xC00D3E82L)
#define HR_MF_SHUTDOWN                   ((HRESULT)0xC00D3E85L)
#define HR_MF_TOPO_CANNOT_CONNECT        ((HRESULT)0xC00D5213L)
#define HR_MF_TOPO_UNSUPPORTED           ((HRESULT)0xC00D5214L)

typedef struct {
    uint64_t node_id;
    GUID     guid_attribute_key;
    uint32_t attr_type;
    uint32_t pad;
    uint64_t value_u64;
} GuestTopoNodeAttrUpdate;

typedef char assert_upd_size[sizeof(GuestTopoNodeAttrUpdate) == 40 ? 1 : -1];

typedef HRESULT (WINAPI *PFN_MFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PFN_MFShutdown)(void);
typedef HRESULT (WINAPI *PFN_MFCreateMediaProcessor)(void **);
typedef HRESULT (WINAPI *PFN_MFCreateTopology)(void **);
typedef HRESULT (WINAPI *PFN_MFCreateTopologyNode)(DWORD, void **);
typedef HRESULT (WINAPI *PFN_MFCreateStandardQualityManager)(void **);
typedef HRESULT (WINAPI *PFN_MFCreateLPCMByteStreamPlugin)(const GUID *, void **);
typedef HRESULT (WINAPI *PFN_MFCreateMFByteStreamOnStream)(void *, void **);
typedef HRESULT (WINAPI *PFN_MFCreateMediaEvent)(DWORD, const GUID *, HRESULT, const void *, void **);
typedef HRESULT (WINAPI *PFN_MFGetService)(void *, const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *PFN_MFGetMultipleServiceProviders)(void *, const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *PFN_CreateStreamOnHGlobal)(HGLOBAL, BOOL, void **);
typedef HRESULT (WINAPI *PFN_PropVariantClear)(void *);

typedef HRESULT (WINAPI *PFN_QI)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *PFN_AddRef)(void *);
typedef ULONG   (WINAPI *PFN_Release)(void *);
typedef HRESULT (WINAPI *PFN_Slot0)(void *);
typedef HRESULT (WINAPI *PFN_Slot1_Ptr)(void *, void **);
typedef HRESULT (WINAPI *PFN_Slot1_U32Ptr)(void *, DWORD *);
typedef HRESULT (WINAPI *PFN_Slot1_HrPtr)(void *, HRESULT *);
typedef HRESULT (WINAPI *PFN_Slot1_U64Ptr)(void *, uint64_t *);
typedef HRESULT (WINAPI *PFN_Slot1_Obj)(void *, void *);
typedef HRESULT (WINAPI *PFN_Slot2_ObjObj)(void *, void *, void *);
typedef HRESULT (WINAPI *PFN_Slot2_ObjPtr)(void *, void *, void **);
typedef HRESULT (WINAPI *PFN_Slot2_U32Ptr)(void *, DWORD, void **);
typedef HRESULT (WINAPI *PFN_Slot2_ObjBool)(void *, void *, BOOL);
typedef HRESULT (WINAPI *PFN_Slot2_GuidPtr)(void *, const GUID *, void *);
typedef HRESULT (WINAPI *PFN_Slot2_GuidU64)(void *, const GUID *, uint64_t);
typedef HRESULT (WINAPI *PFN_Slot2_GuidU64Ptr)(void *, const GUID *, uint64_t *);
typedef HRESULT (WINAPI *PFN_Slot2_GuidWstr)(void *, const GUID *, const WCHAR *);
typedef HRESULT (WINAPI *PFN_Slot2_Start)(void *, const GUID *, const void *);
typedef HRESULT (WINAPI *PFN_Slot3_StartTel)(void *, const GUID *, const void *, void *);
typedef HRESULT (WINAPI *PFN_Slot3_GetService)(void *, const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *PFN_Slot3_Write)(void *, const BYTE *, DWORD, DWORD *);
typedef HRESULT (WINAPI *PFN_Slot3_Seek)(void *, int64_t, DWORD, uint64_t *);
typedef HRESULT (WINAPI *PFN_Slot3_GetSd)(void *, DWORD, BOOL *, void **);
typedef HRESULT (WINAPI *PFN_Slot3_Connect)(void *, DWORD, void *, DWORD);
typedef HRESULT (WINAPI *PFN_Slot3_EndCreate)(void *, void *, DWORD *, void **);
typedef HRESULT (WINAPI *PFN_Slot3_RateBound)(void *, DWORD, BOOL, float *);
typedef HRESULT (WINAPI *PFN_Slot3_IsRateSup)(void *, BOOL, float, float *);
typedef HRESULT (WINAPI *PFN_Slot2_SetRate)(void *, BOOL, float);
typedef HRESULT (WINAPI *PFN_Slot2_GetRate)(void *, BOOL *, float *);
typedef HRESULT (WINAPI *PFN_Slot3_UpdateAttrs)(void *, uint64_t, DWORD, const GuestTopoNodeAttrUpdate *);
typedef HRESULT (WINAPI *PFN_Slot3_LockBuf)(void *, BYTE **, DWORD *, DWORD *);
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
static const GUID kIidMfAsyncCallback = {
    0xa27003cfu, 0x2354u, 0x4f2au,
    { 0x8du, 0x6au, 0xabu, 0x7cu, 0xffu, 0x15u, 0x43u, 0x7eu }
};
static const GUID kIidMfEventGenerator = {
    0x2cd0bd52u, 0xbcd5u, 0x4b89u,
    { 0xb6u, 0x2cu, 0xeau, 0xdcu, 0x0cu, 0x03u, 0x1eu, 0x7du }
};
static const GUID kIidMfMediaProcessor = {
    0x7bc6644eu, 0x2146u, 0x4122u,
    { 0x83u, 0x3cu, 0x27u, 0xd7u, 0x4du, 0x37u, 0x12u, 0x1fu }
};
static const GUID kIidMfMediaProcessorEx = {
    0xfe3de6ecu, 0x1e5du, 0x4741u,
    { 0x9cu, 0x4du, 0x2au, 0x34u, 0x8au, 0x43u, 0xf9u, 0xfcu }
};
static const GUID kIidMfMediaProcessorStream = {
    0x7bc6644fu, 0x2146u, 0x4122u,
    { 0x83u, 0x3cu, 0x27u, 0xd7u, 0x4du, 0x37u, 0x12u, 0x1fu }
};
static const GUID kIidMfGetService = {
    0xfa993888u, 0x4383u, 0x415au,
    { 0xa9u, 0x30u, 0xddu, 0x47u, 0x2au, 0x8cu, 0xf6u, 0xf7u }
};
static const GUID kIidMfGetMultipleServiceProviders = {
    0x6ca60d7eu, 0xe98du, 0x4c2du,
    { 0xb2u, 0x5eu, 0xd4u, 0xb7u, 0xcfu, 0x39u, 0x41u, 0x85u }
};
static const GUID kIidMfRateSupport = {
    0x0a9ccdbcu, 0xd797u, 0x4563u,
    { 0x96u, 0x67u, 0x94u, 0xecu, 0x5du, 0x79u, 0x29u, 0x2du }
};
static const GUID kIidMfRateControl = {
    0x88ddcd21u, 0x03c3u, 0x4275u,
    { 0x91u, 0xedu, 0x55u, 0xeeu, 0x39u, 0x29u, 0x32u, 0x8fu }
};
static const GUID kIidMfTopoNodeAttrEditor = {
    0x676aa6ddu, 0x238au, 0x410du,
    { 0xbbu, 0x99u, 0x65u, 0x66u, 0x8du, 0x01u, 0x60u, 0x5au }
};
static const GUID kIidMfQualityManager = {
    0x8d009d86u, 0x5b9fu, 0x4115u,
    { 0xb1u, 0xfcu, 0x9fu, 0x80u, 0xd5u, 0x2au, 0xb8u, 0xabu }
};
static const GUID kIidMfByteStreamHandler = {
    0xbb420aa4u, 0x765bu, 0x4a1fu,
    { 0x91u, 0xfeu, 0xd6u, 0xa8u, 0xa1u, 0x43u, 0x92u, 0x4cu }
};
static const GUID kIidMfMediaSource = {
    0x279a808du, 0xaec7u, 0x40c8u,
    { 0x9cu, 0x6bu, 0xa6u, 0xb4u, 0x92u, 0xc7u, 0x8au, 0x66u }
};
static const GUID kMfRateControlService = {
    0x866fa297u, 0xb802u, 0x4bf8u,
    { 0x9du, 0xc9u, 0x5eu, 0x3bu, 0x6au, 0x9fu, 0x53u, 0xc9u }
};
static const GUID kMfTopoNodeAttrEditorService = {
    0x65656e1au, 0x077fu, 0x4472u,
    { 0x83u, 0xefu, 0x31u, 0x6fu, 0x11u, 0xd5u, 0x08u, 0x7au }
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
static const GUID kMfTopoNodeMediaStop = {
    0x835c58ebu, 0xe075u, 0x4bc7u,
    { 0xbcu, 0xbau, 0x4du, 0xe0u, 0x00u, 0xdfu, 0x9au, 0xe6u }
};
static const GUID kMfEventOutputNode = {
    0x830f1a8bu, 0xc060u, 0x46ddu,
    { 0xa8u, 0x01u, 0x1cu, 0x95u, 0xdeu, 0xc9u, 0xb1u, 0x07u }
};
static const GUID kMfEventStartPresTime = {
    0x5ad914d0u, 0x9b45u, 0x4a8du,
    { 0xa2u, 0xc0u, 0x81u, 0xd1u, 0xe5u, 0x0bu, 0xfbu, 0x07u }
};
static const GUID kMfEventPresTimeOffset = {
    0x5ad914d1u, 0x9b45u, 0x4a8du,
    { 0xa2u, 0xc0u, 0x81u, 0xd1u, 0xe5u, 0x0bu, 0xfbu, 0x07u }
};
static const GUID kMfEventStartPresTimeAtOut = {
    0x5ad914d2u, 0x9b45u, 0x4a8du,
    { 0xa2u, 0xc0u, 0x81u, 0xd1u, 0xe5u, 0x0bu, 0xfbu, 0x07u }
};
static const GUID kMfByteStreamContentType = {
    0xfc358289u, 0x3cb6u, 0x460cu,
    { 0xa4u, 0x24u, 0xb6u, 0x68u, 0x12u, 0x60u, 0x37u, 0x5au }
};
static const GUID kBogusGuid = {
    0x11223344u, 0x5566u, 0x7788u,
    { 0x99u, 0xaau, 0xbbu, 0xccu, 0xddu, 0xeeu, 0xffu, 0x01u }
};
static const GUID kGuidZero = { 0u, 0u, 0u, { 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u } };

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

// --- Guest IMFAsyncCallback for opening in-memory LPCM source ---
typedef struct {
    void **lpVtbl;
    volatile LONG refs;
    HANDLE ev;
    void *result;
} GuestAsyncCb;

static HRESULT WINAPI gcb_qi(void *this_, const GUID *riid, void **ppv) {
    GuestAsyncCb *self = (GuestAsyncCb *)this_;
    if (!ppv || !riid) return HR_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &kIidUnknown) || guid_eq(riid, &kIidMfAsyncCallback)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI gcb_addref(void *this_) {
    return (ULONG)InterlockedIncrement(&((GuestAsyncCb *)this_)->refs);
}

static ULONG WINAPI gcb_release(void *this_) {
    return (ULONG)InterlockedDecrement(&((GuestAsyncCb *)this_)->refs);
}

static HRESULT WINAPI gcb_get_params(void *this_, DWORD *flags, DWORD *queue) {
    (void)this_;
    if (flags) *flags = 0u;
    if (queue) *queue = 0u;
    return HR_OK;
}

static HRESULT WINAPI gcb_invoke(void *this_, void *pResult) {
    GuestAsyncCb *self = (GuestAsyncCb *)this_;
    if (pResult) {
        call_addref(pResult);
        self->result = pResult;
    }
    SetEvent(self->ev);
    return HR_OK;
}

static void *g_cb_vtbl[5] = {
    (void *)gcb_qi,
    (void *)gcb_addref,
    (void *)gcb_release,
    (void *)gcb_get_params,
    (void *)gcb_invoke
};

// --- Re-entrant guest IMFQualityManager calling Shutdown mid-SetTopology ---
typedef struct {
    void **lpVtbl;
    volatile LONG refs;
    void *proc;
    LONG notified;
    HRESULT shutdown_hr;
} GuestReentrantQm;

static HRESULT WINAPI gqm_qi(void *this_, const GUID *riid, void **ppv) {
    GuestReentrantQm *self = (GuestReentrantQm *)this_;
    if (!ppv || !riid) return HR_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &kIidUnknown) || guid_eq(riid, &kIidMfQualityManager)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI gqm_addref(void *this_) {
    return (ULONG)InterlockedIncrement(&((GuestReentrantQm *)this_)->refs);
}

static ULONG WINAPI gqm_release(void *this_) {
    return (ULONG)InterlockedDecrement(&((GuestReentrantQm *)this_)->refs);
}

static HRESULT WINAPI gqm_notify_topo(void *this_, void *pTopology) {
    GuestReentrantQm *self = (GuestReentrantQm *)this_;
    (void)pTopology;
    InterlockedIncrement(&self->notified);
    if (self->proc) {
        self->shutdown_hr = ((PFN_Slot0)vslot(self->proc, 11))(self->proc);
    }
    return HR_OK;
}

static HRESULT WINAPI gqm_noop(void *this_) {
    (void)this_;
    return HR_OK;
}

static void *g_qm_vtbl[9] = {
    (void *)gqm_qi,
    (void *)gqm_addref,
    (void *)gqm_release,
    (void *)gqm_notify_topo,
    (void *)gqm_noop,
    (void *)gqm_noop,
    (void *)gqm_noop,
    (void *)gqm_noop,
    (void *)gqm_noop
};

// Truncated and full dummy COM objects for BeginGetEvent / EndGetEvent slot validation.
static void *g_trunc_cb_vtbl[5] = {
    (void *)gcb_qi,
    (void *)gcb_addref,
    (void *)gcb_release,
    (void *)gcb_get_params,
    NULL
};

static void *g_trunc_res_vtbl[8] = {
    (void *)gqm_noop,
    (void *)gqm_noop,
    (void *)gqm_noop,
    (void *)gqm_noop,
    (void *)gqm_noop,
    (void *)gqm_noop,
    NULL,
    (void *)gqm_noop
};

static void *g_valid_res_vtbl[8] = {
    (void *)gqm_noop,
    (void *)gqm_noop,
    (void *)gqm_noop,
    (void *)gqm_noop,
    (void *)gqm_noop,
    (void *)gqm_noop,
    (void *)gqm_noop,
    (void *)gqm_noop
};

typedef struct {
    void **lpVtbl;
} GuestDummyObj;

static HRESULT pop_event(void *gen, DWORD *met_out, HRESULT *status_out, BYTE pv_out[24], void **ev_out) {
    void *ev = NULL;
    HRESULT hr = ((PFN_Slot2_U32Ptr)vslot(gen, 3))(gen, MF_EVENT_FLAG_NO_WAIT_VAL, &ev);
    if (hr < 0) return hr;
    CHECK(ev != NULL);
    DWORD met = 0u;
    HRESULT st = HR_FAIL;
    memset(pv_out, 0, 24u);
    CHECK(((PFN_Slot1_U32Ptr)vslot(ev, 33))(ev, &met) == HR_OK);
    CHECK(((PFN_Slot1_HrPtr)vslot(ev, 35))(ev, &st) == HR_OK);
    CHECK(((PFN_Slot1_Obj)vslot(ev, 36))(ev, pv_out) == HR_OK);
    if (met_out) *met_out = met;
    if (status_out) *status_out = st;
    if (ev_out) {
        *ev_out = ev;
    } else {
        call_release(ev);
    }
    return HR_OK;
}

int main(void) {
    HMODULE h_mf = LoadLibraryA("mf.dll");
    HMODULE h_mfplat = LoadLibraryA("mfplat.dll");
    HMODULE h_ole32 = LoadLibraryA("ole32.dll");
    CHECK(h_mf != NULL && h_mfplat != NULL && h_ole32 != NULL);

    BIND(h_mfplat, PFN_MFStartup, MFStartup);
    BIND(h_mfplat, PFN_MFShutdown, MFShutdown);
    BIND(h_mfplat, PFN_MFCreateMFByteStreamOnStream, MFCreateMFByteStreamOnStream);
    BIND(h_mfplat, PFN_MFCreateMediaEvent, MFCreateMediaEvent);
    BIND(h_ole32, PFN_CreateStreamOnHGlobal, CreateStreamOnHGlobal);
    BIND(h_ole32, PFN_PropVariantClear, PropVariantClear);

    BIND(h_mf, PFN_MFCreateMediaProcessor, MFCreateMediaProcessor);
    BIND(h_mf, PFN_MFCreateTopology, MFCreateTopology);
    BIND(h_mf, PFN_MFCreateTopologyNode, MFCreateTopologyNode);
    BIND(h_mf, PFN_MFCreateStandardQualityManager, MFCreateStandardQualityManager);
    BIND(h_mf, PFN_MFCreateLPCMByteStreamPlugin, MFCreateLPCMByteStreamPlugin);
    BIND(h_mf, PFN_MFGetService, MFGetService);
    BIND(h_mf, PFN_MFGetMultipleServiceProviders, MFGetMultipleServiceProviders);

    CHECK(pMFStartup(MF_VERSION_VAL, 0u) == HR_OK);

    // Guard pages for checked guest memory validation.
    BYTE *noaccess = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *rw_guard = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(noaccess != NULL && ro_page != NULL && rw_guard != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot) != 0);
    CHECK(VirtualProtect(rw_guard + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != 0);

    // 1. Factory negative, guard-page, and unaligned (+1) checks.
    CHECK(pMFCreateMediaProcessor(NULL) == HR_INVALIDARG);
    CHECK(pMFCreateMediaProcessor((void **)noaccess) == HR_POINTER);
    CHECK(pMFCreateMediaProcessor((void **)ro_page) == HR_POINTER);

    BYTE unaligned_buf[32];
    memset(unaligned_buf, 0xCC, sizeof(unaligned_buf));
    void **unaligned_out = (void **)(unaligned_buf + 1);
    CHECK(pMFCreateMediaProcessor(unaligned_out) == HR_OK);
    void *proc = NULL;
    memcpy(&proc, unaligned_out, sizeof(proc));
    CHECK(proc != NULL);

    // 2. Canonical 5-interface QI, aliasing, null/bad pointers, and header overlap refusal.
    CHECK(call_qi(proc, &kIidUnknown, NULL) == HR_INVALIDARG);
    CHECK(call_qi(proc, &kIidUnknown, (void **)ro_page) == HR_POINTER);
    void *tmp = (void *)(uintptr_t)0xDEADBEEFu;
    CHECK(call_qi(proc, NULL, &tmp) == HR_POINTER && tmp == NULL);
    tmp = (void *)(uintptr_t)0xDEADBEEFu;
    CHECK(call_qi(proc, (const GUID *)noaccess, &tmp) == HR_POINTER && tmp == NULL);
    CHECK(call_qi(proc, &kBogusGuid, &tmp) == HR_NOINTERFACE && tmp == NULL);
    // Reject output pointer overlapping processor's own COM vtable header.
    CHECK(call_qi(proc, &kIidUnknown, (void **)proc) == HR_POINTER);

    // Aliasing: riid == ppv.
    GUID alias_iid = kIidMfMediaProcessorEx;
    CHECK(call_qi(proc, &alias_iid, (void **)&alias_iid) == HR_OK);
    void *proc_ex = NULL;
    memcpy(&proc_ex, &alias_iid, sizeof(proc_ex));
    CHECK(proc_ex == proc);

    void *mp = NULL, *eg = NULL, *gs = NULL, *multi = NULL, *rs = NULL, *rc = NULL, *ed = NULL, *unk_ed = NULL;
    CHECK(call_qi(proc, &kIidMfMediaProcessor, &mp) == HR_OK && mp == proc);
    call_release(mp);
    CHECK(call_qi(proc, &kIidMfEventGenerator, &eg) == HR_OK && eg == proc);
    CHECK(call_qi(proc, &kIidMfGetService, &gs) == HR_OK && gs != NULL && gs != proc);
    CHECK(call_qi(proc, &kIidMfGetMultipleServiceProviders, &multi) == HR_OK && multi == gs);
    CHECK(call_qi(proc, &kIidMfRateSupport, &rs) == HR_OK && rs != NULL && rs != gs);
    CHECK(call_qi(proc, &kIidMfRateControl, &rc) == HR_OK && rc != NULL && rc != rs);
    CHECK(call_qi(proc, &kIidMfTopoNodeAttrEditor, &ed) == HR_OK && ed != NULL && ed != rc);
    CHECK(call_qi(ed, &kIidUnknown, &unk_ed) == HR_OK && unk_ed == proc);

    // 3. Pre-topology contracts.
    DWORD chars = 0u;
    CHECK(((PFN_Slot1_U32Ptr)vslot(proc, 7))(proc, NULL) == HR_POINTER);
    CHECK(((PFN_Slot1_U32Ptr)vslot(proc, 7))(proc, (DWORD *)ro_page) == HR_POINTER);
    CHECK(((PFN_Slot1_U32Ptr)vslot(proc, 7))(proc, &chars) == HR_MF_UNEXPECTED);

    BYTE empty_pv[24];
    memset(empty_pv, 0, sizeof(empty_pv));
    CHECK(((PFN_Slot2_Start)vslot(proc, 8))(proc, NULL, NULL) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_Start)vslot(proc, 8))(proc, NULL, noaccess) == HR_POINTER);
    CHECK(((PFN_Slot3_StartTel)vslot(proc, 16))(proc, NULL, empty_pv, NULL) == HR_OK);
    DWORD met = 0u;
    HRESULT ev_st = HR_FAIL;
    BYTE ev_pv[24];
    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_SOURCE_STARTED_VAL && ev_st == HR_UNEXPECTED);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);

    CHECK(((PFN_Slot0)vslot(proc, 10))(proc) == HR_OK);
    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_SOURCE_PAUSED_VAL && ev_st == HR_MF_INVALID_STATE_TRANSITION);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);

    CHECK(((PFN_Slot0)vslot(proc, 9))(proc) == HR_OK);
    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_SOURCE_STOPPED_VAL && ev_st == HR_OK);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);

    // Rate support / control pre-topology (real Win64 float XMM2 ABI).
    float rate_val = -1.0f, nearest = -1.0f;
    BOOL thin_val = 99;
    CHECK(((PFN_Slot3_RateBound)vslot(rs, 3))(rs, MFRATE_FORWARD_VAL, FALSE, NULL) == HR_INVALIDARG);
    CHECK(((PFN_Slot3_RateBound)vslot(rs, 3))(rs, MFRATE_FORWARD_VAL, FALSE, &rate_val) == HR_POINTER);
    CHECK(((PFN_Slot3_RateBound)vslot(rs, 4))(rs, MFRATE_FORWARD_VAL, FALSE, &rate_val) == HR_POINTER);
    CHECK(((PFN_Slot3_IsRateSup)vslot(rs, 5))(rs, FALSE, 1.0f, &nearest) == HR_OK && nearest == 1.0f);
    nearest = -2.0f;
    CHECK(((PFN_Slot3_IsRateSup)vslot(rs, 5))(rs, FALSE, 0.0f, &nearest) == HR_OK && nearest == 1.0f);
    nearest = -2.0f;
    CHECK(((PFN_Slot3_IsRateSup)vslot(rs, 5))(rs, FALSE, 2.0f, &nearest) == HR_MF_INVALIDREQUEST && nearest == 1.0f);
    CHECK(((PFN_Slot2_GetRate)vslot(rc, 4))(rc, &thin_val, &rate_val) == HR_OK);
    CHECK(thin_val == FALSE && rate_val == 1.0f);
    CHECK(((PFN_Slot2_SetRate)vslot(rc, 3))(rc, FALSE, 1.0f) == HR_OK);
    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_SOURCE_RATE_CHANGED_VAL && ev_st == HR_UNEXPECTED);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);

    // Attribute editor pre-topology.
    CHECK(((PFN_Slot3_UpdateAttrs)vslot(ed, 3))(ed, 1u, 0u, NULL) == HR_MF_INVALIDREQUEST);

    // HandleStreamSinkFormatInvalidated succeeds when no topology is active (retail 0x1801cf85d).
    void *pre_fmt_ev = NULL;
    CHECK(pMFCreateMediaEvent(1u, &kGuidZero, HR_OK, NULL, &pre_fmt_ev) == HR_OK && pre_fmt_ev != NULL);
    CHECK(((PFN_Slot2_GuidU64)vslot(pre_fmt_ev, 22))(pre_fmt_ev, &kMfEventOutputNode, 77u) == HR_OK);
    CHECK(((PFN_Slot2_ObjBool)vslot(proc, 15))(proc, pre_fmt_ev, FALSE) == HR_OK);
    call_release(pre_fmt_ev);

    // BeginGetEvent / EndGetEvent null args (E_INVALIDARG) & truncated/guard vtables (E_POINTER).
    GuestDummyObj trunc_cb = { g_trunc_cb_vtbl };
    GuestDummyObj valid_cb = { g_cb_vtbl };
    GuestDummyObj trunc_res = { g_trunc_res_vtbl };
    GuestDummyObj valid_res = { g_valid_res_vtbl };
    void *ev_out = NULL;
    CHECK(((PFN_Slot2_ObjObj)vslot(proc, 4))(proc, NULL, NULL) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_ObjObj)vslot(proc, 4))(proc, &trunc_cb, NULL) == HR_POINTER);
    CHECK(((PFN_Slot2_ObjObj)vslot(proc, 4))(proc, (void *)noaccess, NULL) == HR_POINTER);
    CHECK(((PFN_Slot2_ObjPtr)vslot(proc, 5))(proc, NULL, &ev_out) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_ObjPtr)vslot(proc, 5))(proc, &valid_res, NULL) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_ObjPtr)vslot(proc, 5))(proc, NULL, NULL) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_ObjPtr)vslot(proc, 5))(proc, &trunc_res, &ev_out) == HR_POINTER);
    CHECK(((PFN_Slot2_ObjPtr)vslot(proc, 5))(proc, &valid_res, (void **)ro_page) == HR_POINTER);

    // 4. Build direct local in-memory LPCM source -> output node topology (no mismatched copier).
    BYTE raw_pcm[64];
    for (size_t i = 0; i < sizeof(raw_pcm); ++i) {
        raw_pcm[i] = (BYTE)((i * 5u + 3u) & 0xFFu);
    }
    void *mem_stm = NULL;
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &mem_stm) == HR_OK && mem_stm != NULL);
    DWORD written = 0u;
    CHECK(((PFN_Slot3_Write)vslot(mem_stm, 4))(mem_stm, raw_pcm, (DWORD)sizeof(raw_pcm), &written) == HR_OK);
    CHECK(written == (DWORD)sizeof(raw_pcm));
    uint64_t new_pos = 0u;
    CHECK(((PFN_Slot3_Seek)vslot(mem_stm, 5))(mem_stm, 0, 0u, &new_pos) == HR_OK);

    void *bs = NULL;
    CHECK(pMFCreateMFByteStreamOnStream(mem_stm, &bs) == HR_OK && bs != NULL);
    void *bs_attrs = NULL;
    CHECK(call_qi(bs, &kIidMfAttributes, &bs_attrs) == HR_OK && bs_attrs != NULL);
    static const WCHAR kLpcmMime[] = L"audio/L16;rate=16000;channels=1";
    static const WCHAR kLpcmUrl[] = L"C:\\local\\proc347.l16";
    CHECK(((PFN_Slot2_GuidWstr)vslot(bs_attrs, 25))(bs_attrs, &kMfByteStreamContentType, kLpcmMime) == HR_OK);
    call_release(bs_attrs);

    void *lpcm_handler = NULL;
    CHECK(pMFCreateLPCMByteStreamPlugin(&kIidMfByteStreamHandler, &lpcm_handler) == HR_OK && lpcm_handler != NULL);
    GuestAsyncCb open_cb;
    open_cb.lpVtbl = g_cb_vtbl;
    open_cb.refs = 1;
    open_cb.ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    open_cb.result = NULL;
    CHECK(open_cb.ev != NULL);
    CHECK(((PFN_Slot7_BeginCreate)vslot(lpcm_handler, 3))(
        lpcm_handler, bs, kLpcmUrl, MF_RESOLUTION_MEDIASOURCE_VAL, NULL, NULL, &open_cb, NULL
    ) == HR_OK);
    CHECK(WaitForSingleObject(open_cb.ev, 5000u) == WAIT_OBJECT_0);
    CHECK(open_cb.result != NULL);
    DWORD obj_type = 99u;
    void *src_unk = NULL;
    CHECK(((PFN_Slot3_EndCreate)vslot(lpcm_handler, 4))(lpcm_handler, open_cb.result, &obj_type, &src_unk) == HR_OK);
    CHECK(obj_type == MF_OBJECT_MEDIASOURCE_VAL && src_unk != NULL);
    void *lpcm_src = NULL;
    CHECK(call_qi(src_unk, &kIidMfMediaSource, &lpcm_src) == HR_OK && lpcm_src != NULL);
    call_release(src_unk);
    call_release(open_cb.result);
    CloseHandle(open_cb.ev);
    call_release(lpcm_handler);
    call_release(bs);
    call_release(mem_stm);

    void *pd = NULL, *sd = NULL;
    BOOL selected = FALSE;
    CHECK(((PFN_Slot1_Ptr)vslot(lpcm_src, 8))(lpcm_src, &pd) == HR_OK && pd != NULL);
    CHECK(((PFN_Slot3_GetSd)vslot(pd, 34))(pd, 0u, &selected, &sd) == HR_OK && sd != NULL);

    // Reject unsupported transform node and disconnected topology graphs.
    void *bad_topo = NULL, *bad_xform = NULL;
    CHECK(pMFCreateTopology(&bad_topo) == HR_OK && bad_topo != NULL);
    CHECK(pMFCreateTopologyNode(MF_TOPOLOGY_TRANSFORM_VAL, &bad_xform) == HR_OK);
    CHECK(((PFN_Slot1_Obj)vslot(bad_topo, 34))(bad_topo, bad_xform) == HR_OK);
    CHECK(((PFN_Slot2_ObjBool)vslot(proc, 12))(proc, bad_topo, TRUE) == HR_MF_TOPO_UNSUPPORTED);
    call_release(bad_xform);
    call_release(bad_topo);

    void *topo = NULL, *src_node = NULL, *out_node = NULL;
    CHECK(pMFCreateTopology(&topo) == HR_OK && topo != NULL);
    CHECK(pMFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_VAL, &src_node) == HR_OK);
    CHECK(pMFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE_VAL, &out_node) == HR_OK);

    CHECK(((PFN_Slot2_GuidPtr)vslot(src_node, 27))(src_node, &kMfTopoNodeSource, lpcm_src) == HR_OK);
    CHECK(((PFN_Slot2_GuidPtr)vslot(src_node, 27))(src_node, &kMfTopoNodePd, pd) == HR_OK);
    CHECK(((PFN_Slot2_GuidPtr)vslot(src_node, 27))(src_node, &kMfTopoNodeSd, sd) == HR_OK);
    CHECK(((PFN_Slot1_Obj)vslot(topo, 34))(topo, src_node) == HR_OK);
    CHECK(((PFN_Slot1_Obj)vslot(topo, 34))(topo, out_node) == HR_OK);
    // Missing edge between src_node and out_node must be rejected.
    CHECK(((PFN_Slot2_ObjBool)vslot(proc, 12))(proc, topo, TRUE) == HR_MF_TOPO_CANNOT_CONNECT);

    // Connect source node directly to output node.
    CHECK(((PFN_Slot3_Connect)vslot(src_node, 40))(src_node, 0u, out_node, 0u) == HR_OK);

    uint64_t topo_id = 0u, src_node_id = 0u, out_node_id = 0u;
    CHECK(((PFN_Slot1_U64Ptr)vslot(topo, 33))(topo, &topo_id) == HR_OK && topo_id != 0u);
    CHECK(((PFN_Slot1_U64Ptr)vslot(src_node, 36))(src_node, &src_node_id) == HR_OK && src_node_id != 0u);
    CHECK(((PFN_Slot1_U64Ptr)vslot(out_node, 36))(out_node, &out_node_id) == HR_OK && out_node_id != 0u);

    void *std_qm = NULL;
    CHECK(pMFCreateStandardQualityManager(&std_qm) == HR_OK && std_qm != NULL);
    CHECK(((PFN_Slot1_Obj)vslot(proc, 14))(proc, std_qm) == HR_OK);
    CHECK(((PFN_Slot2_ObjBool)vslot(proc, 12))(proc, topo, TRUE) == HR_OK);

    // Verify MESessionNotifyPresentationTime (112) + MEMediaProcessorTopologySet (0x251d).
    void *pres_ev = NULL;
    CHECK(pop_event(proc, &met, &ev_st, ev_pv, &pres_ev) == HR_OK);
    CHECK(met == ME_SESSION_NOTIFY_PRES_TIME && ev_st == HR_OK);
    uint64_t a0 = 99u, a1 = 99u, a2 = 99u;
    CHECK(((PFN_Slot2_GuidU64Ptr)vslot(pres_ev, 8))(pres_ev, &kMfEventStartPresTime, &a0) == HR_OK && a0 == 0u);
    CHECK(((PFN_Slot2_GuidU64Ptr)vslot(pres_ev, 8))(pres_ev, &kMfEventPresTimeOffset, &a1) == HR_OK && a1 == 0u);
    CHECK(((PFN_Slot2_GuidU64Ptr)vslot(pres_ev, 8))(pres_ev, &kMfEventStartPresTimeAtOut, &a2) == HR_OK && a2 == 0u);
    call_release(pres_ev);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);

    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_MP_TOPOLOGY_SET_VAL && ev_st == HR_OK);
    uint16_t vt = 0u;
    memcpy(&vt, ev_pv, sizeof(vt));
    CHECK(vt == VT_UNKNOWN_VAL);
    void *ev_topo = NULL;
    memcpy(&ev_topo, ev_pv + 8, sizeof(ev_topo));
    CHECK(ev_topo == topo);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);

    // 5. GetCharacteristics, IMFGetService, MFGetMultipleServiceProviders.
    chars = 0u;
    CHECK(((PFN_Slot1_U32Ptr)vslot(proc, 7))(proc, &chars) == HR_OK && chars != 0u);

    CHECK(((PFN_Slot3_GetService)vslot(gs, 3))(gs, &kMfRateControlService, &kIidMfRateSupport, NULL) == HR_MF_UNSUPPORTED_SERVICE);
    void *svc_rs = NULL, *svc_ed = NULL, *svc_bad = NULL;
    CHECK(pMFGetService(proc, &kMfRateControlService, &kIidMfRateSupport, &svc_rs) == HR_OK && svc_rs == rs);
    CHECK(pMFGetService(proc, &kMfRateControlService, &kBogusGuid, &svc_bad) == HR_NOINTERFACE && svc_bad == NULL);
    CHECK(pMFGetService(proc, &kMfTopoNodeAttrEditorService, &kIidMfTopoNodeAttrEditor, &svc_ed) == HR_OK && svc_ed == ed);
    CHECK(pMFGetService(proc, &kBogusGuid, &kIidUnknown, &svc_bad) == HR_MF_UNSUPPORTED_SERVICE && svc_bad == NULL);
    call_release(svc_rs);
    call_release(svc_ed);

    void *coll = NULL;
    DWORD coll_cnt = 0u;
    CHECK(pMFGetMultipleServiceProviders(proc, &kMfRateControlService, &kIidMfRateControl, &coll) == HR_OK && coll != NULL);
    CHECK(((PFN_Slot1_U32Ptr)vslot(coll, 3))(coll, &coll_cnt) == HR_OK && coll_cnt == 1u);
    call_release(coll);
    coll = NULL;
    CHECK(pMFGetMultipleServiceProviders(proc, &kMfTopoNodeAttrEditorService, &kIidMfTopoNodeAttrEditor, &coll) == HR_OK && coll != NULL);
    CHECK(((PFN_Slot1_U32Ptr)vslot(coll, 3))(coll, &coll_cnt) == HR_OK && coll_cnt == 1u);
    call_release(coll);

    // 6. IMFTopologyNodeAttributeEditor::UpdateNodeAttributes (retail 0x1801d6d7b..0x1801d6e5e):
    //    applies MF_TOPONODE_MEDIASTOP ONLY to connected source stream nodes, skipping output nodes.
    GuestTopoNodeAttrUpdate upd;
    memset(&upd, 0, sizeof(upd));
    upd.node_id = out_node_id;
    upd.guid_attribute_key = kMfTopoNodeMediaStop;
    upd.attr_type = MF_ATTRIBUTE_UINT64_VAL;
    upd.value_u64 = 111222333ull;
    CHECK(((PFN_Slot3_UpdateAttrs)vslot(ed, 3))(ed, topo_id, 1u, &upd) == HR_OK);
    uint64_t got_stop = 0u;
    CHECK(((PFN_Slot2_GuidU64Ptr)vslot(out_node, 8))(out_node, &kMfTopoNodeMediaStop, &got_stop) == HR_MF_ATTRIBUTENOTFOUND);

    upd.node_id = src_node_id;
    upd.value_u64 = 987654321ull;
    CHECK(((PFN_Slot3_UpdateAttrs)vslot(ed, 3))(ed, topo_id ^ 1u, 1u, &upd) == HR_INVALIDARG);
    CHECK(((PFN_Slot3_UpdateAttrs)vslot(ed, 3))(ed, topo_id, 1u, (const GuestTopoNodeAttrUpdate *)(rw_guard + PAGE_STRIDE - 16u)) == HR_POINTER);
    CHECK(((PFN_Slot3_UpdateAttrs)vslot(ed, 3))(ed, topo_id, 1u, &upd) == HR_OK);
    CHECK(((PFN_Slot2_GuidU64Ptr)vslot(src_node, 8))(src_node, &kMfTopoNodeMediaStop, &got_stop) == HR_OK);
    CHECK(got_stop == 987654321ull);

    // 7. HandleStreamSinkFormatInvalidated (retail 0x1801cf848..0x1801cfa58):
    //    succeeds when MF_EVENT_OUTPUT_NODE is absent or valid connected output node; fails unknown.
    void *fmt_ev = NULL;
    CHECK(pMFCreateMediaEvent(1u, &kGuidZero, HR_OK, NULL, &fmt_ev) == HR_OK && fmt_ev != NULL);
    CHECK(((PFN_Slot2_ObjBool)vslot(proc, 15))(proc, fmt_ev, FALSE) == HR_OK);
    CHECK(((PFN_Slot2_GuidU64)vslot(fmt_ev, 22))(fmt_ev, &kMfEventOutputNode, out_node_id) == HR_OK);
    CHECK(((PFN_Slot2_ObjBool)vslot(proc, 15))(proc, fmt_ev, FALSE) == HR_OK);
    CHECK(((PFN_Slot2_GuidU64)vslot(fmt_ev, 22))(fmt_ev, &kMfEventOutputNode, out_node_id + 9999u) == HR_OK);
    CHECK(((PFN_Slot2_ObjBool)vslot(proc, 15))(proc, fmt_ev, FALSE) == HR_MF_NOT_FOUND);
    call_release(fmt_ev);

    // 8. Active-topology IMFRateSupport + IMFRateControl via Win64 XMM2 float ABI.
    float slowest = -1.0f, fastest = -1.0f;
    CHECK(((PFN_Slot3_RateBound)vslot(rs, 3))(rs, MFRATE_FORWARD_VAL, FALSE, &slowest) == HR_OK && slowest == 0.0f);
    CHECK(((PFN_Slot3_RateBound)vslot(rs, 4))(rs, MFRATE_FORWARD_VAL, FALSE, &fastest) == HR_OK && fastest >= 2.0f);
    CHECK(((PFN_Slot3_IsRateSup)vslot(rs, 5))(rs, FALSE, 2.0f, &nearest) == HR_OK && nearest == 2.0f);
    CHECK(((PFN_Slot3_IsRateSup)vslot(rs, 5))(rs, FALSE, -1.0f, &nearest) == HR_OK && nearest == -1.0f);
    CHECK(((PFN_Slot2_SetRate)vslot(rc, 3))(rc, TRUE, 2.0f) == HR_OK);
    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_SOURCE_RATE_CHANGED_VAL && ev_st == HR_OK);
    memcpy(&vt, ev_pv, sizeof(vt));
    CHECK(vt == VT_R4_VAL);
    float ev_rate = 0.0f;
    memcpy(&ev_rate, ev_pv + 8, sizeof(ev_rate));
    CHECK(ev_rate == 2.0f);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);
    thin_val = FALSE;
    rate_val = 0.0f;
    CHECK(((PFN_Slot2_GetRate)vslot(rc, 4))(rc, &thin_val, &rate_val) == HR_OK);
    CHECK(thin_val == TRUE && rate_val == 2.0f);
    CHECK(((PFN_Slot2_SetRate)vslot(rc, 3))(rc, FALSE, 1.0f) == HR_OK);
    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_SOURCE_RATE_CHANGED_VAL && ev_st == HR_OK);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);

    // 9. Start -> MENewStream + MESourceStarted (VT_I8) -> direct RequestSample LPCM verification.
    CHECK(((PFN_Slot2_Start)vslot(proc, 8))(proc, NULL, empty_pv) == HR_OK);
    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_NEW_STREAM_VAL && ev_st == HR_OK);
    memcpy(&vt, ev_pv, sizeof(vt));
    CHECK(vt == VT_UNKNOWN_VAL);
    void *stream_raw = NULL;
    memcpy(&stream_raw, ev_pv + 8, sizeof(stream_raw));
    CHECK(stream_raw != NULL);
    void *stream = NULL;
    CHECK(call_qi(stream_raw, &kIidMfMediaProcessorStream, &stream) == HR_OK && stream != NULL);
    CHECK(call_qi(stream, &kIidMfMediaProcessorStream, NULL) == HR_INVALIDARG);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);

    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_SOURCE_STARTED_VAL && ev_st == HR_OK);
    memcpy(&vt, ev_pv, sizeof(vt));
    CHECK(vt == VT_I8_VAL);
    int64_t started_ts = -1;
    memcpy(&started_ts, ev_pv + 8, sizeof(started_ts));
    CHECK(started_ts == 0);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);

    // Stream BeginGetEvent / EndGetEvent null args & truncated vtables.
    CHECK(((PFN_Slot2_ObjObj)vslot(stream, 4))(stream, NULL, NULL) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_ObjObj)vslot(stream, 4))(stream, &trunc_cb, NULL) == HR_POINTER);
    CHECK(((PFN_Slot2_ObjPtr)vslot(stream, 5))(stream, NULL, &ev_out) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_ObjPtr)vslot(stream, 5))(stream, &valid_res, NULL) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_ObjPtr)vslot(stream, 5))(stream, &trunc_res, &ev_out) == HR_POINTER);

    uint64_t got_nid = 0u;
    CHECK(((PFN_Slot1_U64Ptr)vslot(stream, 7))(stream, NULL) == HR_POINTER);
    CHECK(((PFN_Slot1_U64Ptr)vslot(stream, 7))(stream, &got_nid) == HR_OK && got_nid == out_node_id);

    // Pull sample & verify 64-byte LPCM payload (BE->LE byte-swapped).
    CHECK(((PFN_Slot1_Obj)vslot(stream, 8))(stream, NULL) == HR_OK);
    CHECK(pop_event(stream, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_MEDIA_SAMPLE_VAL && ev_st == HR_OK);
    memcpy(&vt, ev_pv, sizeof(vt));
    CHECK(vt == VT_UNKNOWN_VAL);
    void *sample = NULL;
    memcpy(&sample, ev_pv + 8, sizeof(sample));
    CHECK(sample != NULL);
    call_addref(sample);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);

    DWORD total_len = 0u;
    CHECK(((PFN_Slot1_U32Ptr)vslot(sample, 45))(sample, &total_len) == HR_OK && total_len == 64u);
    void *buf = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vslot(sample, 40))(sample, 0u, &buf) == HR_OK && buf != NULL);
    BYTE *data_ptr = NULL;
    DWORD max_len = 0u, cur_len = 0u;
    CHECK(((PFN_Slot3_LockBuf)vslot(buf, 3))(buf, &data_ptr, &max_len, &cur_len) == HR_OK);
    CHECK(data_ptr != NULL && cur_len == 64u);
    for (size_t i = 0; i < 64u; i += 2u) {
        CHECK(data_ptr[i] == raw_pcm[i + 1u] && data_ptr[i + 1u] == raw_pcm[i]);
    }
    CHECK(((PFN_Slot0)vslot(buf, 4))(buf) == HR_OK);
    call_release(buf);
    call_release(sample);

    // Second RequestSample drains EOS + EOP; third RequestSample at EOS returns 0xC00D36F2.
    CHECK(((PFN_Slot1_Obj)vslot(stream, 8))(stream, NULL) == HR_OK);
    CHECK(pop_event(stream, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_END_OF_STREAM_VAL && ev_st == HR_OK);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);
    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_END_OF_PRESENTATION_VAL && ev_st == HR_OK);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);
    CHECK(((PFN_Slot1_Obj)vslot(stream, 8))(stream, NULL) == HR_MF_MEDIAPROC_NOT_ACCEPTING);

    // Pause while Started -> S_OK, RequestSample while Paused -> 0xC00D36F2.
    CHECK(((PFN_Slot0)vslot(proc, 10))(proc) == HR_OK);
    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_SOURCE_PAUSED_VAL && ev_st == HR_OK);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);
    CHECK(((PFN_Slot1_Obj)vslot(stream, 8))(stream, NULL) == HR_MF_MEDIAPROC_NOT_ACCEPTING);

    // Stop -> S_OK, RequestSample while Stopped -> 0xC00D36F2.
    CHECK(((PFN_Slot0)vslot(proc, 9))(proc) == HR_OK);
    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_SOURCE_STOPPED_VAL && ev_st == HR_OK);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);
    CHECK(((PFN_Slot1_Obj)vslot(stream, 8))(stream, NULL) == HR_MF_MEDIAPROC_NOT_ACCEPTING);

    // Re-Start with VT_I8(10000 HNS = byte 32) -> MEUpdatedStream + MESourceStarted(VT_I8(10000))
    // and verify byte-swapped tail PCM bytes [32..64].
    BYTE seek_pv[24];
    memset(seek_pv, 0, sizeof(seek_pv));
    uint16_t seek_vt = VT_I8_VAL;
    int64_t seek_pos = 10000;
    memcpy(seek_pv, &seek_vt, sizeof(seek_vt));
    memcpy(seek_pv + 8, &seek_pos, sizeof(seek_pos));
    CHECK(((PFN_Slot2_Start)vslot(proc, 8))(proc, NULL, seek_pv) == HR_OK);
    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_UPDATED_STREAM_VAL && ev_st == HR_OK);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);
    CHECK(pop_event(proc, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_SOURCE_STARTED_VAL && ev_st == HR_OK);
    memcpy(&vt, ev_pv, sizeof(vt));
    CHECK(vt == VT_I8_VAL);
    started_ts = -1;
    memcpy(&started_ts, ev_pv + 8, sizeof(started_ts));
    CHECK(started_ts == 10000);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);

    CHECK(((PFN_Slot1_Obj)vslot(stream, 8))(stream, NULL) == HR_OK);
    CHECK(pop_event(stream, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_MEDIA_SAMPLE_VAL && ev_st == HR_OK);
    void *tail_sample = NULL;
    memcpy(&tail_sample, ev_pv + 8, sizeof(tail_sample));
    CHECK(tail_sample != NULL);
    call_addref(tail_sample);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);
    total_len = 0u;
    CHECK(((PFN_Slot1_U32Ptr)vslot(tail_sample, 45))(tail_sample, &total_len) == HR_OK && total_len == 32u);
    buf = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vslot(tail_sample, 40))(tail_sample, 0u, &buf) == HR_OK && buf != NULL);
    data_ptr = NULL;
    max_len = 0u;
    cur_len = 0u;
    CHECK(((PFN_Slot3_LockBuf)vslot(buf, 3))(buf, &data_ptr, &max_len, &cur_len) == HR_OK);
    CHECK(data_ptr != NULL && cur_len == 32u);
    for (size_t i = 0; i < 32u; i += 2u) {
        CHECK(data_ptr[i] == raw_pcm[32u + i + 1u] && data_ptr[i + 1u] == raw_pcm[32u + i]);
    }
    CHECK(((PFN_Slot0)vslot(buf, 4))(buf) == HR_OK);
    call_release(buf);
    call_release(tail_sample);

    // ForceEndTopology clears topology and retires stream (GetNodeId -> E_FAIL, RequestSample -> MF_E_SHUTDOWN,
    // while Begin/EndGetEvent null args still return E_INVALIDARG before shutdown).
    CHECK(((PFN_Slot1_Obj)vslot(proc, 13))(proc, topo) == HR_OK);
    CHECK(((PFN_Slot2_ObjObj)vslot(stream, 4))(stream, NULL, NULL) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_ObjObj)vslot(stream, 4))(stream, &valid_cb, NULL) == HR_MF_SHUTDOWN);
    CHECK(((PFN_Slot2_ObjPtr)vslot(stream, 5))(stream, NULL, &ev_out) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_ObjPtr)vslot(stream, 5))(stream, &valid_res, NULL) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_ObjPtr)vslot(stream, 5))(stream, &valid_res, &ev_out) == HR_MF_SHUTDOWN);
    CHECK(((PFN_Slot1_U64Ptr)vslot(stream, 7))(stream, &got_nid) == HR_FAIL);
    CHECK(((PFN_Slot1_Obj)vslot(stream, 8))(stream, NULL) == HR_MF_SHUTDOWN);

    // Explicit Shutdown idempotency (S_OK then MF_E_SHUTDOWN), null Begin/EndGetEvent -> E_INVALIDARG.
    CHECK(((PFN_Slot0)vslot(proc, 11))(proc) == HR_OK);
    CHECK(((PFN_Slot0)vslot(proc, 11))(proc) == HR_MF_SHUTDOWN);
    CHECK(((PFN_Slot2_ObjBool)vslot(proc, 12))(proc, topo, TRUE) == HR_MF_SHUTDOWN);
    CHECK(((PFN_Slot2_ObjObj)vslot(proc, 4))(proc, NULL, NULL) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_ObjObj)vslot(proc, 4))(proc, &valid_cb, NULL) == HR_MF_SHUTDOWN);
    CHECK(((PFN_Slot2_ObjPtr)vslot(proc, 5))(proc, NULL, &ev_out) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_ObjPtr)vslot(proc, 5))(proc, &valid_res, NULL) == HR_INVALIDARG);
    CHECK(((PFN_Slot2_ObjPtr)vslot(proc, 5))(proc, &valid_res, &ev_out) == HR_MF_SHUTDOWN);

    call_release(stream);
    call_release(std_qm);
    call_release(unk_ed);
    call_release(ed);
    call_release(rc);
    call_release(rs);
    call_release(multi);
    call_release(gs);
    call_release(eg);
    call_release(proc_ex);
    call_release(proc);

    // 10. Re-entrant guest IMFQualityManager::NotifyTopology calling Shutdown().
    void *proc_re = NULL;
    CHECK(pMFCreateMediaProcessor(&proc_re) == HR_OK && proc_re != NULL);
    GuestReentrantQm re_qm;
    re_qm.lpVtbl = g_qm_vtbl;
    re_qm.refs = 1;
    re_qm.proc = proc_re;
    re_qm.notified = 0;
    re_qm.shutdown_hr = HR_FAIL;
    CHECK(((PFN_Slot1_Obj)vslot(proc_re, 14))(proc_re, &re_qm) == HR_OK);
    CHECK(((PFN_Slot2_ObjBool)vslot(proc_re, 12))(proc_re, topo, TRUE) == HR_MF_SHUTDOWN);
    CHECK(re_qm.notified == 1 && re_qm.shutdown_hr == HR_OK);
    CHECK(((PFN_Slot0)vslot(proc_re, 11))(proc_re) == HR_MF_SHUTDOWN);
    CHECK(pop_event(proc_re, &met, &ev_st, ev_pv, NULL) == HR_MF_SHUTDOWN);
    call_release(proc_re);

    // 11. Platform MFShutdown retires live processor & active stream across generations.
    void *proc_gen = NULL;
    CHECK(pMFCreateMediaProcessor(&proc_gen) == HR_OK && proc_gen != NULL);
    CHECK(((PFN_Slot2_ObjBool)vslot(proc_gen, 12))(proc_gen, topo, TRUE) == HR_OK);
    CHECK(pop_event(proc_gen, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);
    CHECK(pop_event(proc_gen, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);
    CHECK(((PFN_Slot2_Start)vslot(proc_gen, 8))(proc_gen, NULL, empty_pv) == HR_OK);
    CHECK(pop_event(proc_gen, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(met == ME_NEW_STREAM_VAL && ev_st == HR_OK);
    void *gen_stream = NULL;
    memcpy(&gen_stream, ev_pv + 8, sizeof(gen_stream));
    CHECK(gen_stream != NULL);
    call_addref(gen_stream);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);
    CHECK(pop_event(proc_gen, &met, &ev_st, ev_pv, NULL) == HR_OK);
    CHECK(pPropVariantClear(ev_pv) == HR_OK);

    CHECK(pMFShutdown() == HR_OK);
    CHECK(pMFStartup(MF_VERSION_VAL, 0u) == HR_OK);
    // Processor and stream from prior MFStartup generation stay retired!
    CHECK(((PFN_Slot1_U64Ptr)vslot(gen_stream, 7))(gen_stream, &got_nid) == HR_FAIL);
    CHECK(((PFN_Slot1_Obj)vslot(gen_stream, 8))(gen_stream, NULL) == HR_MF_SHUTDOWN);
    CHECK(((PFN_Slot0)vslot(proc_gen, 9))(proc_gen) == HR_MF_SHUTDOWN);
    CHECK(((PFN_Slot0)vslot(proc_gen, 11))(proc_gen) == HR_MF_SHUTDOWN);
    call_release(gen_stream);
    call_release(proc_gen);

    ((PFN_Slot0)vslot(lpcm_src, 12))(lpcm_src);
    call_release(out_node);
    call_release(src_node);
    call_release(topo);
    call_release(sd);
    call_release(pd);
    call_release(lpcm_src);

    CHECK(VirtualFree(rw_guard, 0u, MEM_RELEASE) != 0);
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE) != 0);
    CHECK(VirtualFree(noaccess, 0u, MEM_RELEASE) != 0);
    CHECK(pMFShutdown() == HR_OK);

    puts("PASS zero_processor347");
    return 0;
}
