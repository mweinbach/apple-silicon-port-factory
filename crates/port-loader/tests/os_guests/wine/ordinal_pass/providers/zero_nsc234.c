// Dynamic Win64 guest regression for retail-verified mf.dll!MFCreateLPCMByteStreamPlugin
// (CLSID_LPCMByteStreamPlugin = {3ffb3b8c-eb99-472b-8902-e1c1b05f07cf} in mfnetcore.dll:
//  CLPCMByteStreamPlugin / IMFByteStreamHandler -> CLPCMBytewiseMediaSource /
//  IMFMediaSource + IMFMediaEventGenerator + IMFGetService + IMFRateSupport +
//  IMFRateControl + IMFMediaStream with big-endian audio/L16 to little-endian PCM
//  conversion over strictly local byte streams).
//
// MFCreateNSCByteStreamPlugin ({b084785c-dde0-4d30-8ca8-05a373e185be}, mfnetsrc.dll
// .nsc multicast station announcement handler) is intentionally left unresolved:
// 0/267 mfnetsrc.dll builds on MSDL and no local NSC/multicast media source exists.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define PAGE_STRIDE 0x4000u
#define MF_VERSION_VAL 0x00020070u

#define MF_RESOLUTION_MEDIASOURCE_VAL      0x00000001u
#define MF_RESOLUTION_BYTESTREAM_VAL       0x00000002u
#define MF_RESOLUTION_IGNORE_EXTENSION_VAL 0x00000010u
#define MF_RESOLUTION_KEEP_ALIVE_VAL       0x00000020u

#define MF_OBJECT_MEDIASOURCE_VAL 0u
#define MF_OBJECT_INVALID_VAL     2u

#define MFMEDIASOURCE_CAN_SEEK_VAL  0x00000002u
#define MFMEDIASOURCE_CAN_PAUSE_VAL 0x00000008u

#define MFRATE_FORWARD_VAL 0u
#define MFRATE_REVERSE_VAL 1u

#define MF_SOURCE_READER_FIRST_AUDIO_STREAM_VAL 0xFFFFFFFDu
#define MF_SOURCE_READERF_ENDOFSTREAM_VAL       0x00000002u
#define MF_EVENT_FLAG_NO_WAIT_VAL               1u

#define ME_SOURCE_STARTED_VAL 201u
#define ME_STREAM_STARTED_VAL 202u
#define ME_NEW_STREAM_VAL     205u
#define ME_MEDIA_SAMPLE_VAL   213u

#define HR_OK                       ((HRESULT)0x00000000L)
#define HR_NOTIMPL                  ((HRESULT)0x80004001L)
#define HR_NOINTERFACE              ((HRESULT)0x80004002L)
#define HR_POINTER                  ((HRESULT)0x80004003L)
#define HR_UNEXPECTED               ((HRESULT)0x8000FFFFL)
#define HR_INVALIDARG               ((HRESULT)0x80070057L)
#define HR_MF_UNSUPPORTED_SERVICE   ((HRESULT)0xC00D36BAL)
#define HR_MF_UNSUPPORTED_SCHEME    ((HRESULT)0xC00D36C3L)
#define HR_MF_UNSUPPORTED_RATE      ((HRESULT)0xC00D36D0L)
#define HR_MF_ATTRIBUTENOTFOUND     ((HRESULT)0xC00D36E6L)
#define HR_MF_MUTUALLY_EXCLUSIVE    ((HRESULT)0xC00D36F1L)
#define HR_MF_ASF_INVALIDDATA       ((HRESULT)0xC00D3A9AL)
#define HR_MF_INVALID_STATE_TRANS   ((HRESULT)0xC00D3E82L)
#define HR_MF_SHUTDOWN              ((HRESULT)0xC00D3E85L)

typedef HRESULT (WINAPI *PFN_MFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PFN_MFShutdown)(void);
typedef HRESULT (WINAPI *PFN_MFCreateLPCMByteStreamPlugin)(const GUID *, void **);
typedef HRESULT (WINAPI *PFN_MFCreateMFByteStreamOnStream)(void *, void **);
typedef HRESULT (WINAPI *PFN_MFCreateSourceReaderFromMediaSource)(void *, void *, void **);
typedef HRESULT (WINAPI *PFN_CreateStreamOnHGlobal)(HGLOBAL, BOOL, void **);
typedef HRESULT (WINAPI *PFN_PropVariantClear)(void *);

typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot0)(void *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot1_Ptr)(void *, void **);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot1_U32Ptr)(void *, DWORD *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot2_U32Ptr)(void *, DWORD, void **);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot2_GuidU32)(void *, const GUID *, DWORD *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot2_GuidU64)(void *, const GUID *, uint64_t *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot2_GuidGuid)(void *, const GUID *, GUID *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot2_GuidWstr)(void *, const GUID *, LPCWSTR);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot3_SdByIdx)(void *, DWORD, BOOL *, void **);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot3_Lock)(void *, BYTE **, DWORD *, DWORD *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_GetString)(void *, const GUID *, LPWSTR, UINT32, UINT32 *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_ReadSample)(
    void *, DWORD, DWORD, DWORD *, DWORD *, int64_t *, void **);

static const GUID kGuidNull = { 0u, 0u, 0u, { 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u } };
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
static const GUID kIidMfByteStreamHandler = {
    0xbb420aa4u, 0x765bu, 0x4a1fu,
    { 0x91u, 0xfeu, 0xd6u, 0xa8u, 0xa1u, 0x43u, 0x92u, 0x4cu }
};
static const GUID kIidMfMediaSource = {
    0x279a808du, 0xaec7u, 0x40c8u,
    { 0x9cu, 0x6bu, 0xa6u, 0xb4u, 0x92u, 0xc7u, 0x8au, 0x66u }
};
static const GUID kIidMfMediaEventGenerator = {
    0x2cd0bd52u, 0xbcd5u, 0x4b89u,
    { 0xb6u, 0x2cu, 0xeau, 0xdcu, 0x0cu, 0x03u, 0x1eu, 0x7du }
};
static const GUID kIidMfGetService = {
    0xfa993888u, 0x4383u, 0x415au,
    { 0xa9u, 0x30u, 0xddu, 0x47u, 0x2au, 0x8cu, 0xf6u, 0xf7u }
};
static const GUID kIidMfRateSupport = {
    0x0a9ccdbcu, 0xd797u, 0x4563u,
    { 0x96u, 0x67u, 0x94u, 0xecu, 0x5du, 0x79u, 0x29u, 0x2du }
};
static const GUID kIidMfRateControl = {
    0x88ddcd21u, 0x03c3u, 0x4275u,
    { 0x91u, 0xedu, 0x55u, 0xeeu, 0x39u, 0x29u, 0x32u, 0x8fu }
};
static const GUID kMfRateControlService = {
    0x866fa297u, 0xb802u, 0x4bf8u,
    { 0x9du, 0xc9u, 0x5eu, 0x3bu, 0x6au, 0x9fu, 0x53u, 0xc9u }
};
static const GUID kMfBytestreamContentType = {
    0xfc358289u, 0x3cb6u, 0x460cu,
    { 0xa4u, 0x24u, 0xb6u, 0x68u, 0x12u, 0x60u, 0x37u, 0x5au }
};
static const GUID kMfPdDuration = {
    0x6c990d33u, 0xbb8eu, 0x477au,
    { 0x85u, 0x98u, 0x0du, 0x5du, 0x96u, 0xfcu, 0xd8u, 0x8au }
};
static const GUID kMfPdTotalFileSize = {
    0x6c990d34u, 0xbb8eu, 0x477au,
    { 0x85u, 0x98u, 0x0du, 0x5du, 0x96u, 0xfcu, 0xd8u, 0x8au }
};
static const GUID kMfPdAudioBitrate = {
    0x6c990d35u, 0xbb8eu, 0x477au,
    { 0x85u, 0x98u, 0x0du, 0x5du, 0x96u, 0xfcu, 0xd8u, 0x8au }
};
static const GUID kMfPdMimeType = {
    0x6c990d37u, 0xbb8eu, 0x477au,
    { 0x85u, 0x98u, 0x0du, 0x5du, 0x96u, 0xfcu, 0xd8u, 0x8au }
};
static const GUID kMfMtMajorType = {
    0x48eba18eu, 0xf8c9u, 0x4687u,
    { 0xbfu, 0x11u, 0x0au, 0x74u, 0xc9u, 0xf9u, 0x6au, 0x8fu }
};
static const GUID kMfMtSubtype = {
    0xf7e34c9au, 0x42e8u, 0x4714u,
    { 0xb7u, 0x4bu, 0xcbu, 0x29u, 0xd7u, 0x2cu, 0x35u, 0xe5u }
};
static const GUID kMfMediaTypeAudio = {
    0x73647561u, 0x0000u, 0x0010u,
    { 0x80u, 0x00u, 0x00u, 0xaau, 0x00u, 0x38u, 0x9bu, 0x71u }
};
static const GUID kMfAudioFormatPcm = {
    0x00000001u, 0x0000u, 0x0010u,
    { 0x80u, 0x00u, 0x00u, 0xaau, 0x00u, 0x38u, 0x9bu, 0x71u }
};
static const GUID kMfMtAudioNumChannels = {
    0x37e48bf5u, 0x645eu, 0x4c5bu,
    { 0x89u, 0xdeu, 0xadu, 0xa9u, 0xe2u, 0x9bu, 0x69u, 0x6au }
};
static const GUID kMfMtAudioSamplesPerSec = {
    0x5faeeae7u, 0x0290u, 0x4c31u,
    { 0x9eu, 0x8au, 0xc5u, 0x34u, 0xf6u, 0x8du, 0x9du, 0xbau }
};
static const GUID kMfMtAudioBitsPerSample = {
    0xf2deb57fu, 0x40fau, 0x4764u,
    { 0xaau, 0x33u, 0xedu, 0x4fu, 0x2du, 0x1fu, 0xf6u, 0x69u }
};
static const GUID kMfMtAudioBlockAlign = {
    0x322de230u, 0x9eebu, 0x43bdu,
    { 0xabu, 0x7au, 0xffu, 0x41u, 0x22u, 0x51u, 0x54u, 0x1du }
};
static const GUID kMfMtAudioAvgBytesPerSec = {
    0x1aab75c8u, 0xcfefu, 0x451cu,
    { 0xabu, 0x95u, 0xacu, 0x03u, 0x4bu, 0x8eu, 0x17u, 0x31u }
};
static const GUID kUnknownGuid = {
    0x11223344u, 0x5566u, 0x7788u,
    { 0x99u, 0xaau, 0xbbu, 0xccu, 0xddu, 0xeeu, 0xffu, 0x00u }
};

typedef struct RawPropVariant {
    uint16_t vt;
    uint16_t r1;
    uint16_t r2;
    uint16_t r3;
    uint64_t v1;
    uint64_t v2;
} RawPropVariant;

typedef struct UnkVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
} UnkVtbl;

typedef struct UnkObj {
    const UnkVtbl *lpVtbl;
} UnkObj;

typedef struct ByteStreamHandlerVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *BeginCreateObject)(
        void *, void *, LPCWSTR, DWORD, void *, void **, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndCreateObject)(void *, void *, DWORD *, void **);
    HRESULT (STDMETHODCALLTYPE *CancelObjectCreation)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *GetMaxNumberOfBytesRequiredForResolution)(void *, uint64_t *);
} ByteStreamHandlerVtbl;

typedef struct ByteStreamHandlerObj {
    const ByteStreamHandlerVtbl *lpVtbl;
} ByteStreamHandlerObj;

typedef struct MediaSourceVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetEvent)(void *, DWORD, void **);
    HRESULT (STDMETHODCALLTYPE *BeginGetEvent)(void *, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndGetEvent)(void *, void *, void **);
    HRESULT (STDMETHODCALLTYPE *QueueEvent)(void *, DWORD, const GUID *, HRESULT, const void *);
    HRESULT (STDMETHODCALLTYPE *GetCharacteristics)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *CreatePresentationDescriptor)(void *, void **);
    HRESULT (STDMETHODCALLTYPE *Start)(void *, void *, const GUID *, const void *);
    HRESULT (STDMETHODCALLTYPE *Stop)(void *);
    HRESULT (STDMETHODCALLTYPE *Pause)(void *);
    HRESULT (STDMETHODCALLTYPE *Shutdown)(void *);
} MediaSourceVtbl;

typedef struct MediaSourceObj {
    const MediaSourceVtbl *lpVtbl;
} MediaSourceObj;

typedef struct MediaStreamVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetEvent)(void *, DWORD, void **);
    HRESULT (STDMETHODCALLTYPE *BeginGetEvent)(void *, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndGetEvent)(void *, void *, void **);
    HRESULT (STDMETHODCALLTYPE *QueueEvent)(void *, DWORD, const GUID *, HRESULT, const void *);
    HRESULT (STDMETHODCALLTYPE *GetMediaSource)(void *, void **);
    HRESULT (STDMETHODCALLTYPE *GetStreamDescriptor)(void *, void **);
    HRESULT (STDMETHODCALLTYPE *RequestSample)(void *, void *);
} MediaStreamVtbl;

typedef struct MediaStreamObj {
    const MediaStreamVtbl *lpVtbl;
} MediaStreamObj;

typedef struct GetServiceVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetService)(void *, const GUID *, const GUID *, void **);
} GetServiceVtbl;

typedef struct GetServiceObj {
    const GetServiceVtbl *lpVtbl;
} GetServiceObj;

typedef struct RateSupportVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetSlowestRate)(void *, DWORD, BOOL, float *);
    HRESULT (STDMETHODCALLTYPE *GetFastestRate)(void *, DWORD, BOOL, float *);
    HRESULT (STDMETHODCALLTYPE *IsRateSupported)(void *, BOOL, float, float *);
} RateSupportVtbl;

typedef struct RateSupportObj {
    const RateSupportVtbl *lpVtbl;
} RateSupportObj;

typedef struct RateControlVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *SetRate)(void *, BOOL, float);
    HRESULT (STDMETHODCALLTYPE *GetRate)(void *, BOOL *, float *);
} RateControlVtbl;

typedef struct RateControlObj {
    const RateControlVtbl *lpVtbl;
} RateControlObj;

static void *vtable_slot(void *obj, size_t idx) {
    void **vtbl = *(void ***)obj;
    return vtbl[idx];
}

// ============================================================================
// Capture IMFAsyncCallback
// ============================================================================

typedef struct AsyncCallbackVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetParameters)(void *, DWORD *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *Invoke)(void *, void *);
} AsyncCallbackVtbl;

typedef struct CaptureCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    HANDLE event;
    void *result;
} CaptureCallback;

static HRESULT STDMETHODCALLTYPE cap_cb_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0 ||
        memcmp(riid, &kIidMfAsyncCallback, sizeof(GUID)) == 0) {
        CaptureCallback *cb = (CaptureCallback *)self;
        InterlockedIncrement(&cb->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE cap_cb_add_ref(void *self) {
    CaptureCallback *cb = (CaptureCallback *)self;
    return (ULONG)InterlockedIncrement(&cb->refs);
}

static ULONG STDMETHODCALLTYPE cap_cb_release(void *self) {
    CaptureCallback *cb = (CaptureCallback *)self;
    return (ULONG)InterlockedDecrement(&cb->refs);
}

static HRESULT STDMETHODCALLTYPE cap_cb_get_params(void *self, DWORD *flags, DWORD *queue) {
    (void)self;
    if (flags) *flags = 0u;
    if (queue) *queue = 0u;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE cap_cb_invoke(void *self, void *result) {
    CaptureCallback *cb = (CaptureCallback *)self;
    if (result) {
        ((UnkObj *)result)->lpVtbl->AddRef(result);
    }
    cb->result = result;
    SetEvent(cb->event);
    return HR_OK;
}

static const AsyncCallbackVtbl g_cap_cb_vtbl = {
    cap_cb_qi,
    cap_cb_add_ref,
    cap_cb_release,
    cap_cb_get_params,
    cap_cb_invoke,
};

// ============================================================================
// Hostile IMFAsyncCallback (reentry tests)
// ============================================================================

#define HOSTILE_CORRUPT_VTBL  1
#define HOSTILE_PROTECT_RO    2
#define HOSTILE_RELEASE_OWNER 3

typedef struct HostileCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    int mode;
    int fired;
    void *target;
    HANDLE event;
} HostileCallback;

static HRESULT STDMETHODCALLTYPE hostile_cb_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0 ||
        memcmp(riid, &kIidMfAsyncCallback, sizeof(GUID)) == 0) {
        HostileCallback *cb = (HostileCallback *)self;
        InterlockedIncrement(&cb->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE hostile_cb_add_ref(void *self) {
    HostileCallback *cb = (HostileCallback *)self;
    ULONG n = (ULONG)InterlockedIncrement(&cb->refs);
    if (!cb->fired) {
        cb->fired = 1;
        if (cb->mode == HOSTILE_CORRUPT_VTBL) {
            cb->lpVtbl = (const AsyncCallbackVtbl *)cb->target;
        } else if (cb->mode == HOSTILE_PROTECT_RO) {
            DWORD old_prot = 0u;
            VirtualProtect(cb->target, PAGE_STRIDE, PAGE_READONLY, &old_prot);
        } else if (cb->mode == HOSTILE_RELEASE_OWNER) {
            ByteStreamHandlerObj *owner = (ByteStreamHandlerObj *)cb->target;
            owner->lpVtbl->Release(owner);
        }
    }
    return n;
}

static ULONG STDMETHODCALLTYPE hostile_cb_release(void *self) {
    HostileCallback *cb = (HostileCallback *)self;
    return (ULONG)InterlockedDecrement(&cb->refs);
}

static HRESULT STDMETHODCALLTYPE hostile_cb_get_params(void *self, DWORD *flags, DWORD *queue) {
    (void)self;
    if (flags) *flags = 0u;
    if (queue) *queue = 0u;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE hostile_cb_invoke(void *self, void *result) {
    HostileCallback *cb = (HostileCallback *)self;
    (void)result;
    if (cb->event) {
        SetEvent(cb->event);
    }
    return HR_OK;
}

static const AsyncCallbackVtbl g_hostile_cb_vtbl = {
    hostile_cb_qi,
    hostile_cb_add_ref,
    hostile_cb_release,
    hostile_cb_get_params,
    hostile_cb_invoke,
};

static void wait_refs_eq(volatile LONG *refs, LONG expected) {
    for (int i = 0; i < 200; ++i) {
        if (InterlockedCompareExchange(refs, expected, expected) == expected) {
            return;
        }
        Sleep(10u);
    }
}

static void *make_l16_byte_stream(
    PFN_CreateStreamOnHGlobal pCreateStreamOnHGlobal,
    PFN_MFCreateMFByteStreamOnStream pMFCreateMFByteStreamOnStream,
    const int16_t *samples,
    size_t sample_count,
    LPCWSTR content_type
) {
    size_t byte_len = sample_count * 2u;
    HGLOBAL hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
    if (!hmem) return NULL;
    uint8_t *dst = (uint8_t *)GlobalLock(hmem);
    if (!dst) {
        GlobalFree(hmem);
        return NULL;
    }
    for (size_t i = 0; i < sample_count; ++i) {
        uint16_t u = (uint16_t)samples[i];
        dst[i * 2u]     = (uint8_t)((u >> 8) & 0xFFu);
        dst[i * 2u + 1u] = (uint8_t)(u & 0xFFu);
    }
    GlobalUnlock(hmem);

    void *istream = NULL;
    if (pCreateStreamOnHGlobal(hmem, TRUE, &istream) != HR_OK || !istream) {
        GlobalFree(hmem);
        return NULL;
    }
    void *bs = NULL;
    HRESULT hr = pMFCreateMFByteStreamOnStream(istream, &bs);
    ((UnkObj *)istream)->lpVtbl->Release(istream);
    if (hr != HR_OK || !bs) return NULL;

    if (content_type) {
        void *attrs = NULL;
        hr = ((UnkObj *)bs)->lpVtbl->QueryInterface(bs, &kIidMfAttributes, &attrs);
        if (hr != HR_OK || !attrs) {
            ((UnkObj *)bs)->lpVtbl->Release(bs);
            return NULL;
        }
        hr = ((PFN_Slot2_GuidWstr)vtable_slot(attrs, 25))(
            attrs, &kMfBytestreamContentType, content_type);
        ((UnkObj *)attrs)->lpVtbl->Release(attrs);
        if (hr != HR_OK) {
            ((UnkObj *)bs)->lpVtbl->Release(bs);
            return NULL;
        }
    }
    return bs;
}

int main(void) {
    HMODULE h_mf = LoadLibraryA("mf.dll");
    HMODULE h_mfplat = LoadLibraryA("mfplat.dll");
    HMODULE h_mfrw = LoadLibraryA("mfreadwrite.dll");
    HMODULE h_ole32 = LoadLibraryA("ole32.dll");
    CHECK(h_mf != NULL && h_mfplat != NULL && h_mfrw != NULL && h_ole32 != NULL);

    PFN_MFStartup pMFStartup = (PFN_MFStartup)GetProcAddress(h_mfplat, "MFStartup");
    PFN_MFShutdown pMFShutdown = (PFN_MFShutdown)GetProcAddress(h_mfplat, "MFShutdown");
    PFN_MFCreateLPCMByteStreamPlugin pMFCreateLPCMByteStreamPlugin =
        (PFN_MFCreateLPCMByteStreamPlugin)GetProcAddress(h_mf, "MFCreateLPCMByteStreamPlugin");
    PFN_MFCreateMFByteStreamOnStream pMFCreateMFByteStreamOnStream =
        (PFN_MFCreateMFByteStreamOnStream)GetProcAddress(h_mfplat, "MFCreateMFByteStreamOnStream");
    PFN_MFCreateSourceReaderFromMediaSource pMFCreateSourceReaderFromMediaSource =
        (PFN_MFCreateSourceReaderFromMediaSource)GetProcAddress(
            h_mfrw, "MFCreateSourceReaderFromMediaSource");
    PFN_CreateStreamOnHGlobal pCreateStreamOnHGlobal =
        (PFN_CreateStreamOnHGlobal)GetProcAddress(h_ole32, "CreateStreamOnHGlobal");
    PFN_PropVariantClear pPropVariantClear =
        (PFN_PropVariantClear)GetProcAddress(h_ole32, "PropVariantClear");

    CHECK(pMFStartup != NULL && pMFShutdown != NULL);
    CHECK(pMFCreateLPCMByteStreamPlugin != NULL);
    CHECK(pMFCreateMFByteStreamOnStream != NULL);
    CHECK(pMFCreateSourceReaderFromMediaSource != NULL);
    CHECK(pCreateStreamOnHGlobal != NULL && pPropVariantClear != NULL);

    CHECK(pMFStartup(MF_VERSION_VAL, 0u) == HR_OK);

    // Guard pages for checked-memory tests.
    uint8_t *pair = (uint8_t *)VirtualAlloc(
        NULL, 2u * PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    void *noaccess = pair + PAGE_STRIDE;

    void *ro_page = VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // ========================================================================
    // 1. Factory ABI & negative guards
    // ========================================================================
    void *out = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateLPCMByteStreamPlugin(&kIidMfByteStreamHandler, NULL) == HR_INVALIDARG);
    CHECK(pMFCreateLPCMByteStreamPlugin(&kIidMfByteStreamHandler, (void **)ro_page) == HR_POINTER);
    CHECK(pMFCreateLPCMByteStreamPlugin(&kIidMfByteStreamHandler, (void **)noaccess) == HR_POINTER);
    CHECK(pMFCreateLPCMByteStreamPlugin(NULL, &out) == HR_POINTER && out == NULL);
    out = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateLPCMByteStreamPlugin((const GUID *)noaccess, &out) == HR_POINTER && out == NULL);
    out = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateLPCMByteStreamPlugin(&kUnknownGuid, &out) == HR_NOINTERFACE && out == NULL);

    // Unaligned GUID & out-pointer at odd byte offsets.
    uint8_t unaligned_guid_buf[32];
    uint8_t unaligned_out_buf[32];
    memcpy(unaligned_guid_buf + 1, &kIidMfByteStreamHandler, sizeof(GUID));
    memset(unaligned_out_buf, 0xCC, sizeof(unaligned_out_buf));
    CHECK(pMFCreateLPCMByteStreamPlugin(
        (const GUID *)(unaligned_guid_buf + 1),
        (void **)(unaligned_out_buf + 1)) == HR_OK);
    void *handler_raw = NULL;
    memcpy(&handler_raw, unaligned_out_buf + 1, sizeof(void *));
    CHECK(handler_raw != NULL);
    ByteStreamHandlerObj *handler = (ByteStreamHandlerObj *)handler_raw;

    void *other_raw = NULL;
    CHECK(pMFCreateLPCMByteStreamPlugin(&kIidUnknown, &other_raw) == HR_OK && other_raw != NULL);
    ByteStreamHandlerObj *other = (ByteStreamHandlerObj *)other_raw;

    // QI checks + own-COM-header overlap guard.
    void *qi_out = NULL;
    CHECK(handler->lpVtbl->QueryInterface(handler, &kIidMfByteStreamHandler, &qi_out) == HR_OK);
    CHECK(qi_out == handler);
    ((UnkObj *)qi_out)->lpVtbl->Release(qi_out);
    CHECK(handler->lpVtbl->QueryInterface(handler, &kUnknownGuid, &qi_out) == HR_NOINTERFACE);
    CHECK(handler->lpVtbl->QueryInterface(handler, &kIidUnknown, (void **)handler) == HR_POINTER);

    // GetMaxNumberOfBytesRequiredForResolution -> 0; CancelObjectCreation -> E_NOTIMPL.
    CHECK(handler->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(handler, NULL) == HR_POINTER);
    CHECK(handler->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(
        handler, (uint64_t *)ro_page) == HR_POINTER);
    uint8_t unaligned_max_buf[16];
    memset(unaligned_max_buf, 0xAA, sizeof(unaligned_max_buf));
    CHECK(handler->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(
        handler, (uint64_t *)(unaligned_max_buf + 1)) == HR_OK);
    uint64_t max_bytes = 999u;
    memcpy(&max_bytes, unaligned_max_buf + 1, sizeof(uint64_t));
    CHECK(max_bytes == 0u);
    CHECK(handler->lpVtbl->CancelObjectCreation(handler, NULL) == HR_NOTIMPL);

    // ========================================================================
    // 2. Build local seekable audio/L16 byte streams (positive & negative)
    // ========================================================================
    enum { kMonoSamples = 400 };
    int16_t mono_expected[kMonoSamples];
    for (int i = 0; i < kMonoSamples; ++i) {
        mono_expected[i] = (int16_t)((i * 73) - 14000);
    }
    void *l16_bs = make_l16_byte_stream(
        pCreateStreamOnHGlobal, pMFCreateMFByteStreamOnStream,
        mono_expected, kMonoSamples, L"audio/L16;rate=16000;channels=1");
    CHECK(l16_bs != NULL);

    void *no_mime_bs = make_l16_byte_stream(
        pCreateStreamOnHGlobal, pMFCreateMFByteStreamOnStream,
        mono_expected, 16u, NULL);
    CHECK(no_mime_bs != NULL);

    void *bad_mime_bs = make_l16_byte_stream(
        pCreateStreamOnHGlobal, pMFCreateMFByteStreamOnStream,
        mono_expected, 16u, L"audio/wav");
    CHECK(bad_mime_bs != NULL);

    void *bad_rate_bs = make_l16_byte_stream(
        pCreateStreamOnHGlobal, pMFCreateMFByteStreamOnStream,
        mono_expected, 16u, L"audio/L16;rate=48001");
    CHECK(bad_rate_bs != NULL);

    void *bad_ch_bs = make_l16_byte_stream(
        pCreateStreamOnHGlobal, pMFCreateMFByteStreamOnStream,
        mono_expected, 16u, L"audio/L16;channels=11");
    CHECK(bad_ch_bs != NULL);

    void *bad_eq_bs = make_l16_byte_stream(
        pCreateStreamOnHGlobal, pMFCreateMFByteStreamOnStream,
        mono_expected, 16u, L"audio/L16;rate=1=2");
    CHECK(bad_eq_bs != NULL);

    CaptureCallback cap_cb;
    cap_cb.lpVtbl = &g_cap_cb_vtbl;
    cap_cb.refs = 1;
    cap_cb.event = CreateEventW(NULL, FALSE, FALSE, NULL);
    cap_cb.result = NULL;
    CHECK(cap_cb.event != NULL);

    // ========================================================================
    // 3. BeginCreateObject & EndCreateObject negative guards
    // ========================================================================
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, NULL, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_INVALIDARG);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, l16_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, NULL, NULL) == HR_INVALIDARG);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, l16_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, (void **)ro_page, &cap_cb, NULL) == HR_POINTER);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, l16_bs, NULL,
        MF_RESOLUTION_MEDIASOURCE_VAL | MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_MUTUALLY_EXCLUSIVE);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, l16_bs, NULL,
        MF_RESOLUTION_IGNORE_EXTENSION_VAL | MF_RESOLUTION_KEEP_ALIVE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_MUTUALLY_EXCLUSIVE);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, l16_bs, NULL, MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_INVALIDARG);

    // Remote URL hints rejected with MF_E_UNSUPPORTED_SCHEME.
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, l16_bs, L"http://example.invalid/stream.l16",
        MF_RESOLUTION_MEDIASOURCE_VAL, NULL, NULL, &cap_cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, l16_bs, L"mms://example.invalid/live",
        MF_RESOLUTION_MEDIASOURCE_VAL, NULL, NULL, &cap_cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, l16_bs, L"\\\\server\\share\\audio.l16",
        MF_RESOLUTION_MEDIASOURCE_VAL, NULL, NULL, &cap_cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, l16_bs, L"file://remote/audio.l16",
        MF_RESOLUTION_MEDIASOURCE_VAL, NULL, NULL, &cap_cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);

    // MIME & attribute validation errors returned synchronously before callback.
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, no_mime_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_ATTRIBUTENOTFOUND);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, bad_mime_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_ASF_INVALIDDATA);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, bad_rate_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_ASF_INVALIDDATA);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, bad_ch_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_ASF_INVALIDDATA);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, bad_eq_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_INVALIDARG);

    DWORD obj_type = 99u;
    void *resolved_obj = NULL;
    CHECK(handler->lpVtbl->EndCreateObject(handler, NULL, &obj_type, &resolved_obj) == HR_INVALIDARG);
    CHECK(handler->lpVtbl->EndCreateObject(handler, (void *)&cap_cb, NULL, &resolved_obj) == HR_INVALIDARG);
    CHECK(handler->lpVtbl->EndCreateObject(handler, (void *)&cap_cb, &obj_type, NULL) == HR_INVALIDARG);
    CHECK(handler->lpVtbl->EndCreateObject(
        handler, (void *)&cap_cb, (DWORD *)ro_page, &resolved_obj) == HR_POINTER);
    CHECK(handler->lpVtbl->EndCreateObject(
        handler, (void *)&cap_cb, &obj_type, (void **)ro_page) == HR_POINTER);
    {
        uint8_t overlap[16];
        CHECK(handler->lpVtbl->EndCreateObject(
            handler, (void *)&cap_cb, (DWORD *)(overlap + 2), (void **)(overlap + 4)) == HR_INVALIDARG);
    }

    // ========================================================================
    // 4. Positive resolution of local audio/L16;rate=16000;channels=1
    // ========================================================================
    void *cookie = (void *)(uintptr_t)0x5555u;
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, l16_bs, L"file:///C:/local/tone.l16", MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, &cookie, &cap_cb, NULL) == HR_OK);
    CHECK(cookie == NULL);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    CHECK(cap_cb.result != NULL);

    // Cross-plugin EndCreateObject fails with E_UNEXPECTED without consuming result.
    obj_type = 99u;
    resolved_obj = (void *)(uintptr_t)0x9999u;
    CHECK(other->lpVtbl->EndCreateObject(other, cap_cb.result, &obj_type, &resolved_obj) == HR_UNEXPECTED);
    CHECK(obj_type == MF_OBJECT_INVALID_VAL && resolved_obj == NULL);

    // Valid EndCreateObject succeeds; second call returns E_UNEXPECTED.
    CHECK(handler->lpVtbl->EndCreateObject(handler, cap_cb.result, &obj_type, &resolved_obj) == HR_OK);
    CHECK(obj_type == MF_OBJECT_MEDIASOURCE_VAL && resolved_obj != NULL);
    void *dup_obj = NULL;
    CHECK(handler->lpVtbl->EndCreateObject(handler, cap_cb.result, &obj_type, &dup_obj) == HR_UNEXPECTED);
    CHECK(dup_obj == NULL);
    ((UnkObj *)cap_cb.result)->lpVtbl->Release(cap_cb.result);
    cap_cb.result = NULL;

    // Verify IMFMediaSource, PD attributes, and media type.
    void *src_raw = NULL;
    CHECK(((UnkObj *)resolved_obj)->lpVtbl->QueryInterface(
        resolved_obj, &kIidMfMediaSource, &src_raw) == HR_OK && src_raw != NULL);
    void *meg_raw = NULL;
    CHECK(((UnkObj *)resolved_obj)->lpVtbl->QueryInterface(
        resolved_obj, &kIidMfMediaEventGenerator, &meg_raw) == HR_OK && meg_raw == src_raw);
    ((UnkObj *)meg_raw)->lpVtbl->Release(meg_raw);
    ((UnkObj *)resolved_obj)->lpVtbl->Release(resolved_obj);
    MediaSourceObj *src = (MediaSourceObj *)src_raw;

    DWORD src_chars = 0u;
    CHECK(src->lpVtbl->GetCharacteristics(src, &src_chars) == HR_OK);
    CHECK((src_chars & (MFMEDIASOURCE_CAN_SEEK_VAL | MFMEDIASOURCE_CAN_PAUSE_VAL)) ==
          (MFMEDIASOURCE_CAN_SEEK_VAL | MFMEDIASOURCE_CAN_PAUSE_VAL));

    void *pd = NULL;
    CHECK(src->lpVtbl->CreatePresentationDescriptor(src, &pd) == HR_OK && pd != NULL);
    uint64_t pd_dur = 0u, pd_size = 0u;
    DWORD pd_bitrate = 0u;
    CHECK(((PFN_Slot2_GuidU64)vtable_slot(pd, 8))(pd, &kMfPdDuration, &pd_dur) == HR_OK);
    CHECK(pd_dur == 250000u); // 400 frames / 16000 Hz = 25 ms = 250,000 HNS
    CHECK(((PFN_Slot2_GuidU64)vtable_slot(pd, 8))(pd, &kMfPdTotalFileSize, &pd_size) == HR_OK);
    CHECK(pd_size == 800u);
    CHECK(((PFN_Slot2_GuidU32)vtable_slot(pd, 7))(pd, &kMfPdAudioBitrate, &pd_bitrate) == HR_OK);
    CHECK(pd_bitrate == 256000u);

    WCHAR pd_mime[128];
    UINT32 pd_mime_len = 0u;
    CHECK(((PFN_GetString)vtable_slot(pd, 12))(pd, &kMfPdMimeType, pd_mime, 128u, &pd_mime_len) == HR_OK);
    CHECK(wcscmp(pd_mime, L"audio/L16;rate=16000;channels=1") == 0);

    BOOL sd_sel = FALSE;
    void *sd = NULL;
    CHECK(((PFN_Slot3_SdByIdx)vtable_slot(pd, 34))(pd, 0u, &sd_sel, &sd) == HR_OK);
    CHECK(sd_sel && sd != NULL);
    void *mth = NULL;
    CHECK(((PFN_Slot1_Ptr)vtable_slot(sd, 34))(sd, &mth) == HR_OK && mth != NULL);
    void *mt = NULL;
    CHECK(((PFN_Slot1_Ptr)vtable_slot(mth, 7))(mth, &mt) == HR_OK && mt != NULL);

    GUID mt_major = kGuidNull, mt_sub = kGuidNull;
    DWORD mt_sr = 0u, mt_ch = 0u, mt_bps = 0u, mt_ba = 0u, mt_abps = 0u;
    CHECK(((PFN_Slot2_GuidGuid)vtable_slot(mt, 10))(mt, &kMfMtMajorType, &mt_major) == HR_OK);
    CHECK(((PFN_Slot2_GuidGuid)vtable_slot(mt, 10))(mt, &kMfMtSubtype, &mt_sub) == HR_OK);
    CHECK(memcmp(&mt_major, &kMfMediaTypeAudio, sizeof(GUID)) == 0);
    CHECK(memcmp(&mt_sub, &kMfAudioFormatPcm, sizeof(GUID)) == 0);
    CHECK(((PFN_Slot2_GuidU32)vtable_slot(mt, 7))(mt, &kMfMtAudioSamplesPerSec, &mt_sr) == HR_OK);
    CHECK(((PFN_Slot2_GuidU32)vtable_slot(mt, 7))(mt, &kMfMtAudioNumChannels, &mt_ch) == HR_OK);
    CHECK(((PFN_Slot2_GuidU32)vtable_slot(mt, 7))(mt, &kMfMtAudioBitsPerSample, &mt_bps) == HR_OK);
    CHECK(((PFN_Slot2_GuidU32)vtable_slot(mt, 7))(mt, &kMfMtAudioBlockAlign, &mt_ba) == HR_OK);
    CHECK(((PFN_Slot2_GuidU32)vtable_slot(mt, 7))(mt, &kMfMtAudioAvgBytesPerSec, &mt_abps) == HR_OK);
    CHECK(mt_sr == 16000u && mt_ch == 1u && mt_bps == 16u && mt_ba == 2u && mt_abps == 32000u);

    ((UnkObj *)mt)->lpVtbl->Release(mt);
    ((UnkObj *)mth)->lpVtbl->Release(mth);
    ((UnkObj *)sd)->lpVtbl->Release(sd);
    ((UnkObj *)pd)->lpVtbl->Release(pd);

    // ========================================================================
    // 5. IMFGetService(MF_RATE_CONTROL_SERVICE) -> IMFRateSupport & IMFRateControl
    // ========================================================================
    void *gs_raw = NULL;
    CHECK(src->lpVtbl->QueryInterface(src, &kIidMfGetService, &gs_raw) == HR_OK && gs_raw != NULL);
    GetServiceObj *gs = (GetServiceObj *)gs_raw;

    void *bad_svc_out = (void *)(uintptr_t)0x1111u;
    CHECK(gs->lpVtbl->GetService(gs, &kUnknownGuid, &kIidMfRateSupport, &bad_svc_out)
        == HR_MF_UNSUPPORTED_SERVICE && bad_svc_out == NULL);
    CHECK(gs->lpVtbl->GetService(gs, &kMfRateControlService, &kUnknownGuid, &bad_svc_out)
        == HR_NOINTERFACE && bad_svc_out == NULL);

    void *rs_raw = NULL;
    CHECK(gs->lpVtbl->GetService(gs, &kMfRateControlService, &kIidMfRateSupport, &rs_raw) == HR_OK);
    RateSupportObj *rs = (RateSupportObj *)rs_raw;
    float slow_fwd = -1.0f, fast_fwd = 0.0f, fast_rev = 0.0f, nearest = 0.0f;
    CHECK(rs->lpVtbl->GetSlowestRate(rs, MFRATE_FORWARD_VAL, FALSE, &slow_fwd) == HR_OK);
    CHECK(slow_fwd == 0.0f);
    CHECK(rs->lpVtbl->GetFastestRate(rs, MFRATE_FORWARD_VAL, FALSE, &fast_fwd) == HR_OK);
    CHECK(fast_fwd == 1000000.0f);
    CHECK(rs->lpVtbl->GetFastestRate(rs, MFRATE_REVERSE_VAL, FALSE, &fast_rev) == HR_OK);
    CHECK(fast_rev == -1000000.0f);
    CHECK(rs->lpVtbl->IsRateSupported(rs, FALSE, 2.0f, &nearest) == HR_OK && nearest == 2.0f);
    CHECK(rs->lpVtbl->IsRateSupported(rs, FALSE, 2000000.0f, &nearest) == HR_MF_UNSUPPORTED_RATE);
    CHECK(nearest == 1000000.0f);

    void *rc_raw = NULL;
    CHECK(gs->lpVtbl->GetService(gs, &kMfRateControlService, &kIidMfRateControl, &rc_raw) == HR_OK);
    RateControlObj *rc = (RateControlObj *)rc_raw;
    BOOL got_thin = TRUE;
    float got_rate = 0.0f;
    CHECK(rc->lpVtbl->SetRate(rc, FALSE, 1.5f) == HR_OK);
    CHECK(rc->lpVtbl->GetRate(rc, &got_thin, &got_rate) == HR_OK);
    CHECK(got_thin == FALSE && got_rate == 1.5f);
    CHECK(rc->lpVtbl->SetRate(rc, FALSE, 1.0f) == HR_OK);
    rc->lpVtbl->Release(rc);
    rs->lpVtbl->Release(rs);
    gs->lpVtbl->Release(gs);

    // ========================================================================
    // 6. Decode full stream through IMFSourceReader and verify exact L16->LE swap
    // ========================================================================
    void *reader = NULL;
    CHECK(pMFCreateSourceReaderFromMediaSource(src, NULL, &reader) == HR_OK && reader != NULL);
    int16_t decoded[kMonoSamples];
    size_t decoded_count = 0u;
    for (;;) {
        DWORD actual_idx = 0u, flags = 0u;
        int64_t ts = 0;
        void *sample = NULL;
        CHECK(((PFN_ReadSample)vtable_slot(reader, 9))(
            reader, MF_SOURCE_READER_FIRST_AUDIO_STREAM_VAL, 0u,
            &actual_idx, &flags, &ts, &sample) == HR_OK);
        if (sample) {
            void *buf = NULL;
            CHECK(((PFN_Slot2_U32Ptr)vtable_slot(sample, 40))(sample, 0u, &buf) == HR_OK && buf != NULL);
            BYTE *data = NULL;
            DWORD cur_len = 0u;
            CHECK(((PFN_Slot3_Lock)vtable_slot(buf, 3))(buf, &data, NULL, &cur_len) == HR_OK);
            CHECK(data != NULL && (cur_len % 2u) == 0u);
            for (DWORD off = 0u; off < cur_len; off += 2u) {
                CHECK(decoded_count < kMonoSamples);
                uint16_t lo = data[off];
                uint16_t hi = data[off + 1u];
                decoded[decoded_count++] = (int16_t)((hi << 8) | lo);
            }
            CHECK(((PFN_Slot0)vtable_slot(buf, 4))(buf) == HR_OK);
            ((UnkObj *)buf)->lpVtbl->Release(buf);
            ((UnkObj *)sample)->lpVtbl->Release(sample);
        }
        if ((flags & MF_SOURCE_READERF_ENDOFSTREAM_VAL) != 0u) {
            break;
        }
    }
    CHECK(decoded_count == kMonoSamples);
    CHECK(memcmp(decoded, mono_expected, sizeof(mono_expected)) == 0);
    ((UnkObj *)reader)->lpVtbl->Release(reader);
    // SourceReader shuts down source on release by default.
    CHECK(src->lpVtbl->Shutdown(src) == HR_MF_SHUTDOWN);
    src->lpVtbl->Release(src);

    // ========================================================================
    // 7. Reverse-rate stereo sample delivery + Pause/Stop/Shutdown lifecycle
    // ========================================================================
    const int16_t stereo_be[4] = { 100, -200, 300, -400 };
    void *stereo_bs = make_l16_byte_stream(
        pCreateStreamOnHGlobal, pMFCreateMFByteStreamOnStream,
        stereo_be, 4u, L"audio/L16;rate=8000;channels=2");
    CHECK(stereo_bs != NULL);

    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, stereo_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    CHECK(cap_cb.result != NULL);
    void *src2_unk = NULL;
    CHECK(handler->lpVtbl->EndCreateObject(handler, cap_cb.result, &obj_type, &src2_unk) == HR_OK);
    ((UnkObj *)cap_cb.result)->lpVtbl->Release(cap_cb.result);
    cap_cb.result = NULL;

    void *src2_raw = NULL;
    CHECK(((UnkObj *)src2_unk)->lpVtbl->QueryInterface(
        src2_unk, &kIidMfMediaSource, &src2_raw) == HR_OK);
    ((UnkObj *)src2_unk)->lpVtbl->Release(src2_unk);
    MediaSourceObj *src2 = (MediaSourceObj *)src2_raw;

    void *rc2_raw = NULL;
    CHECK(src2->lpVtbl->QueryInterface(src2, &kIidMfRateControl, &rc2_raw) == HR_OK);
    RateControlObj *rc2 = (RateControlObj *)rc2_raw;
    CHECK(rc2->lpVtbl->SetRate(rc2, FALSE, -1.0f) == HR_OK);
    rc2->lpVtbl->Release(rc2);

    void *pd2 = NULL;
    CHECK(src2->lpVtbl->CreatePresentationDescriptor(src2, &pd2) == HR_OK);
    RawPropVariant start_end;
    memset(&start_end, 0, sizeof(start_end));
    start_end.vt = 20u; // VT_I8
    start_end.v1 = 2500u; // 2 frames at 8 kHz = 2500 HNS
    CHECK(src2->lpVtbl->Start(src2, pd2, &kGuidNull, &start_end) == HR_OK);

    void *ev_ns = NULL;
    CHECK(src2->lpVtbl->GetEvent(src2, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_ns) == HR_OK);
    DWORD met = 0u;
    CHECK(((PFN_Slot1_U32Ptr)vtable_slot(ev_ns, 33))(ev_ns, &met) == HR_OK);
    CHECK(met == ME_NEW_STREAM_VAL);
    RawPropVariant pv_stream;
    memset(&pv_stream, 0, sizeof(pv_stream));
    CHECK(((PFN_Slot1_Ptr)vtable_slot(ev_ns, 36))(ev_ns, (void **)&pv_stream) == HR_OK);
    MediaStreamObj *stream2 = (MediaStreamObj *)(uintptr_t)pv_stream.v1;
    CHECK(stream2 != NULL);
    stream2->lpVtbl->AddRef(stream2);
    CHECK(pPropVariantClear(&pv_stream) == HR_OK);
    ((UnkObj *)ev_ns)->lpVtbl->Release(ev_ns);

    void *ev_src_st = NULL;
    CHECK(src2->lpVtbl->GetEvent(src2, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_src_st) == HR_OK);
    CHECK(((PFN_Slot1_U32Ptr)vtable_slot(ev_src_st, 33))(ev_src_st, &met) == HR_OK);
    CHECK(met == ME_SOURCE_STARTED_VAL);
    ((UnkObj *)ev_src_st)->lpVtbl->Release(ev_src_st);

    void *ev_ss = NULL;
    CHECK(stream2->lpVtbl->GetEvent(stream2, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_ss) == HR_OK);
    CHECK(((PFN_Slot1_U32Ptr)vtable_slot(ev_ss, 33))(ev_ss, &met) == HR_OK);
    CHECK(met == ME_STREAM_STARTED_VAL);
    ((UnkObj *)ev_ss)->lpVtbl->Release(ev_ss);

    CHECK(stream2->lpVtbl->RequestSample(stream2, NULL) == HR_OK);
    void *ev_sample = NULL;
    CHECK(stream2->lpVtbl->GetEvent(stream2, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_sample) == HR_OK);
    CHECK(((PFN_Slot1_U32Ptr)vtable_slot(ev_sample, 33))(ev_sample, &met) == HR_OK);
    CHECK(met == ME_MEDIA_SAMPLE_VAL);
    RawPropVariant pv_sample;
    memset(&pv_sample, 0, sizeof(pv_sample));
    CHECK(((PFN_Slot1_Ptr)vtable_slot(ev_sample, 36))(ev_sample, (void **)&pv_sample) == HR_OK);
    void *sample2 = (void *)(uintptr_t)pv_sample.v1;
    CHECK(sample2 != NULL);
    ((UnkObj *)sample2)->lpVtbl->AddRef(sample2);
    CHECK(pPropVariantClear(&pv_sample) == HR_OK);
    ((UnkObj *)ev_sample)->lpVtbl->Release(ev_sample);

    void *buf2 = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vtable_slot(sample2, 40))(sample2, 0u, &buf2) == HR_OK);
    BYTE *data2 = NULL;
    DWORD cur2 = 0u;
    CHECK(((PFN_Slot3_Lock)vtable_slot(buf2, 3))(buf2, &data2, NULL, &cur2) == HR_OK);
    CHECK(cur2 == 8u);
    int16_t rev_got[4];
    for (int i = 0; i < 4; ++i) {
        rev_got[i] = (int16_t)(((uint16_t)data2[i * 2 + 1] << 8) | (uint16_t)data2[i * 2]);
    }
    CHECK(rev_got[0] == 300 && rev_got[1] == -400 && rev_got[2] == 100 && rev_got[3] == -200);
    CHECK(((PFN_Slot0)vtable_slot(buf2, 4))(buf2) == HR_OK);
    ((UnkObj *)buf2)->lpVtbl->Release(buf2);
    ((UnkObj *)sample2)->lpVtbl->Release(sample2);

    CHECK(src2->lpVtbl->Pause(src2) == HR_OK);
    CHECK(src2->lpVtbl->Stop(src2) == HR_OK);
    CHECK(src2->lpVtbl->Pause(src2) == HR_MF_INVALID_STATE_TRANS);
    CHECK(src2->lpVtbl->Shutdown(src2) == HR_OK);
    CHECK(src2->lpVtbl->Shutdown(src2) == HR_MF_SHUTDOWN);

    stream2->lpVtbl->Release(stream2);
    ((UnkObj *)pd2)->lpVtbl->Release(pd2);
    src2->lpVtbl->Release(src2);
    ((UnkObj *)stereo_bs)->lpVtbl->Release(stereo_bs);

    // ========================================================================
    // 8. Hostile callback reentry (corrupt vtable, protect cookie RO, release owner)
    // ========================================================================
    {
        HostileCallback h1;
        h1.lpVtbl = &g_hostile_cb_vtbl;
        h1.refs = 1;
        h1.fired = 0;
        h1.mode = HOSTILE_CORRUPT_VTBL;
        h1.target = noaccess;
        h1.event = NULL;
        CHECK(handler->lpVtbl->BeginCreateObject(
            handler, l16_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
            NULL, NULL, &h1, NULL) == HR_POINTER);
        h1.lpVtbl = &g_hostile_cb_vtbl;

        void *cookie_page = VirtualAlloc(
            NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(cookie_page != NULL);
        HostileCallback h2;
        h2.lpVtbl = &g_hostile_cb_vtbl;
        h2.refs = 1;
        h2.fired = 0;
        h2.mode = HOSTILE_PROTECT_RO;
        h2.target = cookie_page;
        h2.event = NULL;
        CHECK(handler->lpVtbl->BeginCreateObject(
            handler, l16_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
            NULL, (void **)cookie_page, &h2, NULL) == HR_POINTER);
        VirtualFree(cookie_page, 0u, MEM_RELEASE);

        void *doomed_raw = NULL;
        CHECK(pMFCreateLPCMByteStreamPlugin(&kIidMfByteStreamHandler, &doomed_raw) == HR_OK
            && doomed_raw != NULL);
        ByteStreamHandlerObj *doomed = (ByteStreamHandlerObj *)doomed_raw;
        HostileCallback h3;
        h3.lpVtbl = &g_hostile_cb_vtbl;
        h3.refs = 1;
        h3.fired = 0;
        h3.mode = HOSTILE_RELEASE_OWNER;
        h3.target = doomed;
        h3.event = CreateEventW(NULL, FALSE, FALSE, NULL);
        CHECK(h3.event != NULL);
        CHECK(doomed->lpVtbl->BeginCreateObject(
            doomed, l16_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
            NULL, NULL, &h3, NULL) == HR_OK);
        CHECK(WaitForSingleObject(h3.event, 5000u) == WAIT_OBJECT_0);
        wait_refs_eq(&h3.refs, 1);
        CHECK(InterlockedCompareExchange(&h3.refs, 1, 1) == 1);
        CloseHandle(h3.event);
    }

    // Cleanup all remaining resources and platform.
    ((UnkObj *)l16_bs)->lpVtbl->Release(l16_bs);
    ((UnkObj *)no_mime_bs)->lpVtbl->Release(no_mime_bs);
    ((UnkObj *)bad_mime_bs)->lpVtbl->Release(bad_mime_bs);
    ((UnkObj *)bad_rate_bs)->lpVtbl->Release(bad_rate_bs);
    ((UnkObj *)bad_ch_bs)->lpVtbl->Release(bad_ch_bs);
    ((UnkObj *)bad_eq_bs)->lpVtbl->Release(bad_eq_bs);
    other->lpVtbl->Release(other);
    handler->lpVtbl->Release(handler);
    CloseHandle(cap_cb.event);
    VirtualFree(pair, 0u, MEM_RELEASE);
    VirtualFree(ro_page, 0u, MEM_RELEASE);

    CHECK(pMFShutdown() == HR_OK);
    puts("PASS zero_nsc234");
    return 0;
}
