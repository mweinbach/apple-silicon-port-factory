// Dynamic Win64 guest regression for retail-verified mf.dll!MFCreateASFByteStreamPlugin
// (CLSID_AsfByteStreamPlugin -> IMFByteStreamHandler delegating ASF parsing & resolution
// to the shared mfasfsrcsnk / mfplat providers behind private live-owned COM tables,
// checked unaligned memory, and per-reentry callback/stream vtable revalidation).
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

#define MF_SOURCE_READER_FIRST_AUDIO_STREAM_VAL 0xFFFFFFFDu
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
#define HR_MF_UNEXPECTED            ((HRESULT)0xC00D36BBL)
#define HR_MF_UNSUPPORTED_SCHEME    ((HRESULT)0xC00D36C3L)
#define HR_MF_UNSUPPORTED_BS_TYPE   ((HRESULT)0xC00D36C4L)
#define HR_MF_OPERATION_CANCELLED   ((HRESULT)0xC00D36EDL)
#define HR_MF_NOT_SEEKABLE          ((HRESULT)0xC00D36EEL)
#define HR_MF_MUTUALLY_EXCLUSIVE    ((HRESULT)0xC00D36F1L)
#define HR_MF_ASF_INVALIDDATA       ((HRESULT)0xC00D3A9AL)
#define HR_MF_INVALID_STATE_TRANS   ((HRESULT)0xC00D3E82L)
#define HR_MF_SHUTDOWN              ((HRESULT)0xC00D3E85L)

typedef HRESULT (WINAPI *PFN_MFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PFN_MFShutdown)(void);
typedef HRESULT (WINAPI *PFN_MFCreateASFByteStreamPlugin)(const GUID *, void **);
typedef HRESULT (WINAPI *PFN_MFCreateASFMediaSink)(void *, void **);
typedef HRESULT (WINAPI *PFN_MFCreateASFProfile)(void **);
typedef HRESULT (WINAPI *PFN_MFCreateMediaType)(void **);
typedef HRESULT (WINAPI *PFN_MFInitMediaTypeFromWaveFormatEx)(void *, const void *, UINT32);
typedef HRESULT (WINAPI *PFN_MFCreateSample)(void **);
typedef HRESULT (WINAPI *PFN_MFCreateMemoryBuffer)(DWORD, void **);
typedef HRESULT (WINAPI *PFN_MFCreateMFByteStreamOnStream)(void *, void **);
typedef HRESULT (WINAPI *PFN_MFCreateSourceReaderFromMediaSource)(void *, void *, void **);
typedef HRESULT (WINAPI *PFN_CreateStreamOnHGlobal)(HGLOBAL, BOOL, void **);
typedef HRESULT (WINAPI *PFN_PropVariantClear)(void *);

typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot0)(void *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot1_Obj)(void *, void *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot1_Ptr)(void *, void **);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot1_U32)(void *, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot1_U32Ptr)(void *, DWORD *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot1_I64)(void *, int64_t);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot1_I64Ptr)(void *, int64_t *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot2_U32Ptr)(void *, DWORD, void **);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot2_ObjPtr)(void *, void *, void **);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot2_ObjObj)(void *, void *, void *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot3_Lock)(void *, BYTE **, DWORD *, DWORD *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot3_Start)(void *, void *, const GUID *, const void *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_GetString)(void *, const GUID *, LPWSTR, UINT32, UINT32 *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_ReadSample)(
    void *, DWORD, DWORD, DWORD *, DWORD *, int64_t *, void **);
typedef void *(STDMETHODCALLTYPE *PFN_GetStateNoAddRef)(void *);

static const GUID kGuidNull = { 0u, 0u, 0u, { 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u } };
static const GUID kIidUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID kIidMfAsyncCallback = {
    0xa27003cfu, 0x2354u, 0x4f2au,
    { 0x8du, 0x6au, 0xabu, 0x7cu, 0xffu, 0x15u, 0x43u, 0x7eu }
};
static const GUID kIidMfByteStream = {
    0xad4c1b00u, 0x4bf7u, 0x422fu,
    { 0x91u, 0x75u, 0x75u, 0x66u, 0x93u, 0xd9u, 0x13u, 0x0du }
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
static const GUID kIidMfAsfContentInfo = {
    0xb1dca5cdu, 0xd5dau, 0x4451u,
    { 0x8eu, 0x9eu, 0xdbu, 0x5cu, 0x59u, 0x91u, 0x4eu, 0xadu }
};
static const GUID kMfPdMimeType = {
    0x6c990d37u, 0xbb8eu, 0x477au,
    { 0x85u, 0x98u, 0x0du, 0x5du, 0x96u, 0xfcu, 0xd8u, 0x8au }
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

typedef struct ByteStreamVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetCapabilities)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetLength)(void *, uint64_t *);
    HRESULT (STDMETHODCALLTYPE *SetLength)(void *, uint64_t);
    HRESULT (STDMETHODCALLTYPE *GetCurrentPosition)(void *, uint64_t *);
    HRESULT (STDMETHODCALLTYPE *SetCurrentPosition)(void *, uint64_t);
    HRESULT (STDMETHODCALLTYPE *IsEndOfStream)(void *, BOOL *);
    HRESULT (STDMETHODCALLTYPE *Read)(void *, BYTE *, ULONG, ULONG *);
    HRESULT (STDMETHODCALLTYPE *BeginRead)(void *, BYTE *, ULONG, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndRead)(void *, void *, ULONG *);
    HRESULT (STDMETHODCALLTYPE *Write)(void *, const BYTE *, ULONG, ULONG *);
    HRESULT (STDMETHODCALLTYPE *BeginWrite)(void *, const BYTE *, ULONG, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndWrite)(void *, void *, ULONG *);
    HRESULT (STDMETHODCALLTYPE *Seek)(void *, DWORD, int64_t, DWORD, uint64_t *);
    HRESULT (STDMETHODCALLTYPE *Flush)(void *);
    HRESULT (STDMETHODCALLTYPE *Close)(void *);
} ByteStreamVtbl;

typedef struct ByteStreamObj {
    const ByteStreamVtbl *lpVtbl;
} ByteStreamObj;

typedef struct AsyncCallbackVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetParameters)(void *, DWORD *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *Invoke)(void *, void *);
} AsyncCallbackVtbl;

static void *vslot(void *obj, size_t idx) {
    void **vtbl = *(void ***)obj;
    return vtbl[idx];
}

static uint32_t rd_u32(const void *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static uint64_t rd_u64(const void *p) {
    uint64_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void *rd_ptr(const void *p) {
    void *v = NULL;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void copy_wide_odd(uint8_t *buf, size_t buf_sz, const WCHAR *src) {
    size_t n = wcslen(src) + 1u;
    size_t bytes = n * sizeof(WCHAR);
    memset(buf, 0x5A, buf_sz);
    if (bytes + 1u <= buf_sz) {
        memcpy(buf + 1u, src, bytes);
    }
}

static void wait_refs_eq(volatile LONG *refs, LONG target) {
    for (int i = 0; i < 500; ++i) {
        if (InterlockedCompareExchange(refs, target, target) == target) {
            return;
        }
        Sleep(1u);
    }
}

// ============================================================================
// Guest State Object, Capture Callback, Reentrant Callback & Hostile Callback
// ============================================================================

typedef struct StateObj {
    const UnkVtbl *lpVtbl;
    volatile LONG refs;
} StateObj;

static HRESULT STDMETHODCALLTYPE state_qi(void *self, const GUID *riid, void **ppv) {
    StateObj *st = (StateObj *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0) {
        InterlockedIncrement(&st->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE state_add_ref(void *self) {
    return (ULONG)InterlockedIncrement(&((StateObj *)self)->refs);
}

static ULONG STDMETHODCALLTYPE state_release(void *self) {
    return (ULONG)InterlockedDecrement(&((StateObj *)self)->refs);
}

static const UnkVtbl g_state_vtbl = {
    state_qi,
    state_add_ref,
    state_release,
};

typedef struct CaptureCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    HANDLE event;
    void *result;
} CaptureCallback;

static HRESULT STDMETHODCALLTYPE capture_cb_qi(void *self, const GUID *riid, void **ppv) {
    CaptureCallback *cb = (CaptureCallback *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &kIidMfAsyncCallback, sizeof(GUID)) == 0) {
        InterlockedIncrement(&cb->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE capture_cb_add_ref(void *self) {
    return (ULONG)InterlockedIncrement(&((CaptureCallback *)self)->refs);
}

static ULONG STDMETHODCALLTYPE capture_cb_release(void *self) {
    return (ULONG)InterlockedDecrement(&((CaptureCallback *)self)->refs);
}

static HRESULT STDMETHODCALLTYPE capture_cb_get_params(void *self, DWORD *flags, DWORD *queue) {
    (void)self;
    (void)flags;
    (void)queue;
    return HR_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE capture_cb_invoke(void *self, void *result) {
    CaptureCallback *cb = (CaptureCallback *)self;
    if (result) {
        ((UnkObj *)result)->lpVtbl->AddRef(result);
    }
    cb->result = result;
    SetEvent(cb->event);
    return HR_OK;
}

static const AsyncCallbackVtbl g_capture_cb_vtbl = {
    capture_cb_qi,
    capture_cb_add_ref,
    capture_cb_release,
    capture_cb_get_params,
    capture_cb_invoke,
};

typedef struct ReentrantCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    HANDLE event;
    ByteStreamHandlerObj *handler;
    HRESULT end_hr;
    DWORD obj_type;
    void *obj;
} ReentrantCallback;

static HRESULT STDMETHODCALLTYPE reentrant_cb_qi(void *self, const GUID *riid, void **ppv) {
    ReentrantCallback *cb = (ReentrantCallback *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &kIidMfAsyncCallback, sizeof(GUID)) == 0) {
        InterlockedIncrement(&cb->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE reentrant_cb_add_ref(void *self) {
    return (ULONG)InterlockedIncrement(&((ReentrantCallback *)self)->refs);
}

static ULONG STDMETHODCALLTYPE reentrant_cb_release(void *self) {
    return (ULONG)InterlockedDecrement(&((ReentrantCallback *)self)->refs);
}

static HRESULT STDMETHODCALLTYPE reentrant_cb_get_params(void *self, DWORD *flags, DWORD *queue) {
    (void)self;
    (void)flags;
    (void)queue;
    return HR_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE reentrant_cb_invoke(void *self, void *result) {
    ReentrantCallback *cb = (ReentrantCallback *)self;
    cb->end_hr = cb->handler->lpVtbl->EndCreateObject(
        cb->handler, result, &cb->obj_type, &cb->obj);
    SetEvent(cb->event);
    return HR_OK;
}

static const AsyncCallbackVtbl g_reentrant_cb_vtbl = {
    reentrant_cb_qi,
    reentrant_cb_add_ref,
    reentrant_cb_release,
    reentrant_cb_get_params,
    reentrant_cb_invoke,
};

#define HOSTILE_CORRUPT_VTBL  1
#define HOSTILE_PROTECT_RO    2
#define HOSTILE_RELEASE_OWNER 3
#define HOSTILE_CHANGE_INVOKE 4

typedef struct HostileCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    LONG fired;
    int mode;
    void *target;
    HANDLE event;
} HostileCallback;

static HRESULT STDMETHODCALLTYPE hostile_cb_qi(void *self, const GUID *riid, void **ppv) {
    HostileCallback *cb = (HostileCallback *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &kIidMfAsyncCallback, sizeof(GUID)) == 0) {
        InterlockedIncrement(&cb->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE hostile_cb_add_ref(void *self) {
    HostileCallback *cb = (HostileCallback *)self;
    ULONG n = (ULONG)InterlockedIncrement(&cb->refs);
    if (InterlockedCompareExchange(&cb->fired, 1, 0) == 0) {
        if (cb->mode == HOSTILE_CORRUPT_VTBL) {
            cb->lpVtbl = (const AsyncCallbackVtbl *)cb->target;
        } else if (cb->mode == HOSTILE_PROTECT_RO) {
            DWORD old_prot = 0;
            VirtualProtect(cb->target, PAGE_STRIDE, PAGE_READONLY, &old_prot);
        } else if (cb->mode == HOSTILE_RELEASE_OWNER) {
            ByteStreamHandlerObj *doomed = (ByteStreamHandlerObj *)cb->target;
            doomed->lpVtbl->Release(doomed);
        }
    }
    return n;
}

static ULONG STDMETHODCALLTYPE hostile_cb_release(void *self) {
    return (ULONG)InterlockedDecrement(&((HostileCallback *)self)->refs);
}

static HRESULT STDMETHODCALLTYPE hostile_cb_get_params(void *self, DWORD *flags, DWORD *queue) {
    HostileCallback *cb = (HostileCallback *)self;
    if (cb->mode == HOSTILE_CHANGE_INVOKE) {
        cb->lpVtbl = (const AsyncCallbackVtbl *)cb->target;
        SetEvent(cb->event);
    }
    (void)flags;
    (void)queue;
    return HR_NOTIMPL;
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

// ============================================================================
// Guest-Implemented `IMFByteStream` (Normal, Non-Seekable, Blocking Cancel)
// ============================================================================

typedef struct GuestMemStream {
    const ByteStreamVtbl *lpVtbl;
    volatile LONG refs;
    DWORD caps;
    const BYTE *data;
    uint64_t len;
    uint64_t pos;
    HANDLE entered_read;
    HANDLE release_read;
} GuestMemStream;

static HRESULT STDMETHODCALLTYPE borrowed_handler_qi(void *self, const GUID *riid, void **ppv) {
    (void)riid;
    *ppv = ((void **)self)[1];  // Not a byte stream, and deliberately no AddRef.
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE gms_qi(void *self, const GUID *riid, void **ppv) {
    GuestMemStream *s = (GuestMemStream *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &kIidMfByteStream, sizeof(GUID)) == 0) {
        InterlockedIncrement(&s->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE gms_add_ref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestMemStream *)self)->refs);
}

static ULONG STDMETHODCALLTYPE gms_release(void *self) {
    return (ULONG)InterlockedDecrement(&((GuestMemStream *)self)->refs);
}

static HRESULT STDMETHODCALLTYPE gms_get_caps(void *self, DWORD *out) {
    if (!out) return HR_POINTER;
    *out = ((GuestMemStream *)self)->caps;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE gms_get_len(void *self, uint64_t *out) {
    if (!out) return HR_POINTER;
    *out = ((GuestMemStream *)self)->len;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE gms_set_len(void *self, uint64_t len) {
    (void)self;
    (void)len;
    return HR_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE gms_get_pos(void *self, uint64_t *out) {
    if (!out) return HR_POINTER;
    *out = ((GuestMemStream *)self)->pos;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE gms_set_pos(void *self, uint64_t pos) {
    ((GuestMemStream *)self)->pos = pos;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE gms_is_eos(void *self, BOOL *out) {
    GuestMemStream *s = (GuestMemStream *)self;
    if (!out) return HR_POINTER;
    *out = (s->pos >= s->len) ? TRUE : FALSE;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE gms_read(void *self, BYTE *pb, ULONG cb, ULONG *pcb_read) {
    GuestMemStream *s = (GuestMemStream *)self;
    if (!pcb_read || (cb != 0u && !pb)) return HR_POINTER;
    if (s->entered_read) {
        SetEvent(s->entered_read);
    }
    if (s->release_read) {
        WaitForSingleObject(s->release_read, 5000u);
    }
    if (s->pos >= s->len) {
        *pcb_read = 0u;
        return HR_OK;
    }
    uint64_t avail = s->len - s->pos;
    ULONG take = (avail < (uint64_t)cb) ? (ULONG)avail : cb;
    if (take > 0u) {
        memcpy(pb, s->data + s->pos, take);
    }
    s->pos += take;
    *pcb_read = take;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE gms_begin_read(
    void *self, BYTE *pb, ULONG cb, void *cbk, void *st) {
    (void)self; (void)pb; (void)cb; (void)cbk; (void)st;
    return HR_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE gms_end_read(void *self, void *res, ULONG *n) {
    (void)self; (void)res; (void)n;
    return HR_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE gms_write(
    void *self, const BYTE *pb, ULONG cb, ULONG *pcb_written) {
    (void)self; (void)pb; (void)cb; (void)pcb_written;
    return HR_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE gms_begin_write(
    void *self, const BYTE *pb, ULONG cb, void *cbk, void *st) {
    (void)self; (void)pb; (void)cb; (void)cbk; (void)st;
    return HR_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE gms_end_write(void *self, void *res, ULONG *n) {
    (void)self; (void)res; (void)n;
    return HR_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE gms_seek(
    void *self, DWORD origin, int64_t off, DWORD flags, uint64_t *cur) {
    (void)self; (void)origin; (void)off; (void)flags; (void)cur;
    return HR_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE gms_flush(void *self) {
    (void)self;
    return HR_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE gms_close(void *self) {
    (void)self;
    return HR_OK;
}

static const ByteStreamVtbl g_guest_stream_vtbl = {
    gms_qi,
    gms_add_ref,
    gms_release,
    gms_get_caps,
    gms_get_len,
    gms_set_len,
    gms_get_pos,
    gms_set_pos,
    gms_is_eos,
    gms_read,
    gms_begin_read,
    gms_end_read,
    gms_write,
    gms_begin_write,
    gms_end_write,
    gms_seek,
    gms_flush,
    gms_close,
};

int main(void) {
    HMODULE h_mfplat = LoadLibraryA("mfplat.dll");
    HMODULE h_mf = LoadLibraryA("mf.dll");
    HMODULE h_mfrw = LoadLibraryA("mfreadwrite.dll");
    HMODULE h_ole32 = LoadLibraryA("ole32.dll");
    CHECK(h_mfplat != NULL && h_mf != NULL && h_mfrw != NULL && h_ole32 != NULL);

    PFN_MFStartup pMFStartup =
        (PFN_MFStartup)(void *)GetProcAddress(h_mfplat, "MFStartup");
    PFN_MFShutdown pMFShutdown =
        (PFN_MFShutdown)(void *)GetProcAddress(h_mfplat, "MFShutdown");
    PFN_MFCreateMediaType pMFCreateMediaType =
        (PFN_MFCreateMediaType)(void *)GetProcAddress(h_mfplat, "MFCreateMediaType");
    PFN_MFInitMediaTypeFromWaveFormatEx pMFInitMediaTypeFromWaveFormatEx =
        (PFN_MFInitMediaTypeFromWaveFormatEx)(void *)GetProcAddress(
            h_mfplat, "MFInitMediaTypeFromWaveFormatEx");
    PFN_MFCreateSample pMFCreateSample =
        (PFN_MFCreateSample)(void *)GetProcAddress(h_mfplat, "MFCreateSample");
    PFN_MFCreateMemoryBuffer pMFCreateMemoryBuffer =
        (PFN_MFCreateMemoryBuffer)(void *)GetProcAddress(h_mfplat, "MFCreateMemoryBuffer");
    PFN_MFCreateMFByteStreamOnStream pMFCreateMFByteStreamOnStream =
        (PFN_MFCreateMFByteStreamOnStream)(void *)GetProcAddress(
            h_mfplat, "MFCreateMFByteStreamOnStream");

    PFN_MFCreateASFByteStreamPlugin pMFCreateASFByteStreamPlugin =
        (PFN_MFCreateASFByteStreamPlugin)(void *)GetProcAddress(
            h_mf, "MFCreateASFByteStreamPlugin");
    PFN_MFCreateASFMediaSink pMFCreateASFMediaSink =
        (PFN_MFCreateASFMediaSink)(void *)GetProcAddress(h_mf, "MFCreateASFMediaSink");
    PFN_MFCreateASFProfile pMFCreateASFProfile =
        (PFN_MFCreateASFProfile)(void *)GetProcAddress(h_mf, "MFCreateASFProfile");

    PFN_MFCreateSourceReaderFromMediaSource pMFCreateSourceReaderFromMediaSource =
        (PFN_MFCreateSourceReaderFromMediaSource)(void *)GetProcAddress(
            h_mfrw, "MFCreateSourceReaderFromMediaSource");

    PFN_CreateStreamOnHGlobal pCreateStreamOnHGlobal =
        (PFN_CreateStreamOnHGlobal)(void *)GetProcAddress(h_ole32, "CreateStreamOnHGlobal");
    PFN_PropVariantClear pPropVariantClear =
        (PFN_PropVariantClear)(void *)GetProcAddress(h_ole32, "PropVariantClear");

    CHECK(pMFStartup != NULL && pMFShutdown != NULL);
    CHECK(pMFCreateMediaType != NULL && pMFInitMediaTypeFromWaveFormatEx != NULL);
    CHECK(pMFCreateSample != NULL && pMFCreateMemoryBuffer != NULL);
    CHECK(pMFCreateMFByteStreamOnStream != NULL);
    CHECK(pMFCreateASFByteStreamPlugin != NULL);
    CHECK(pMFCreateASFMediaSink != NULL && pMFCreateASFProfile != NULL);
    CHECK(pMFCreateSourceReaderFromMediaSource != NULL);
    CHECK(pCreateStreamOnHGlobal != NULL && pPropVariantClear != NULL);

    CHECK(pMFStartup(MF_VERSION_VAL, 0u) == HR_OK);

    // Guard / read-only pages for boundary checks.
    BYTE *pair = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL);
    DWORD old_prot = 0;
    BYTE *noaccess = pair + PAGE_STRIDE;
    CHECK(VirtualProtect(noaccess, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != 0);

    BYTE *ro_page = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot) != 0);

    // ========================================================================
    // 1. Factory argument validation, aliasing, unaligned memory & QI identity
    // ========================================================================
    CHECK(pMFCreateASFByteStreamPlugin(&kIidMfByteStreamHandler, NULL) == HR_INVALIDARG);
    CHECK(pMFCreateASFByteStreamPlugin(&kIidMfByteStreamHandler, (void **)noaccess) == HR_POINTER);
    CHECK(pMFCreateASFByteStreamPlugin(&kIidMfByteStreamHandler, (void **)ro_page) == HR_POINTER);

    void *out_ptr = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateASFByteStreamPlugin(NULL, &out_ptr) == HR_POINTER && out_ptr == NULL);
    out_ptr = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateASFByteStreamPlugin((const GUID *)noaccess, &out_ptr) == HR_POINTER
        && out_ptr == NULL);
    out_ptr = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateASFByteStreamPlugin(&kIidMfMediaSource, &out_ptr) == HR_NOINTERFACE
        && out_ptr == NULL);

    // Unaligned riid (+1) and unaligned ppv (+1) with sentinel canaries.
    uint8_t odd_iid[18];
    uint8_t odd_out[10];
    memset(odd_iid, 0xAA, sizeof(odd_iid));
    memset(odd_out, 0xBB, sizeof(odd_out));
    memcpy(odd_iid + 1, &kIidMfByteStreamHandler, sizeof(GUID));
    CHECK(pMFCreateASFByteStreamPlugin(
        (const GUID *)(odd_iid + 1), (void **)(odd_out + 1)) == HR_OK);
    CHECK(odd_iid[0] == 0xAA && odd_iid[17] == 0xAA);
    CHECK(odd_out[0] == 0xBB && odd_out[9] == 0xBB);
    ByteStreamHandlerObj *handler = (ByteStreamHandlerObj *)rd_ptr(odd_out + 1);
    CHECK(handler != NULL);

    // Aliasing riid == ppv.
    uint8_t alias_buf[16];
    memcpy(alias_buf, &kIidMfByteStreamHandler, sizeof(GUID));
    CHECK(pMFCreateASFByteStreamPlugin(
        (const GUID *)alias_buf, (void **)alias_buf) == HR_OK);
    ByteStreamHandlerObj *other = (ByteStreamHandlerObj *)rd_ptr(alias_buf);
    CHECK(other != NULL && other != handler);

    // Output overlapping our own live COM header is rejected cleanly.
    const ByteStreamHandlerVtbl *saved_vtbl = handler->lpVtbl;
    CHECK(pMFCreateASFByteStreamPlugin(&kIidMfByteStreamHandler, (void **)handler) == HR_POINTER);
    CHECK(handler->lpVtbl == saved_vtbl);

    // QI identity and negative checks.
    void *qi_unk = NULL;
    void *qi_bsh = NULL;
    CHECK(handler->lpVtbl->QueryInterface(handler, &kIidUnknown, &qi_unk) == HR_OK);
    CHECK(handler->lpVtbl->QueryInterface(handler, &kIidMfByteStreamHandler, &qi_bsh) == HR_OK);
    CHECK(qi_unk == (void *)handler && qi_bsh == (void *)handler);
    ((UnkObj *)qi_unk)->lpVtbl->Release(qi_unk);
    ((UnkObj *)qi_bsh)->lpVtbl->Release(qi_bsh);

    CHECK(handler->lpVtbl->QueryInterface(handler, &kIidUnknown, NULL) == HR_POINTER);
    CHECK(handler->lpVtbl->QueryInterface(handler, &kIidUnknown, (void **)ro_page) == HR_POINTER);
    out_ptr = (void *)(uintptr_t)0x5678u;
    CHECK(handler->lpVtbl->QueryInterface(handler, NULL, &out_ptr) == HR_POINTER
        && out_ptr == NULL);
    out_ptr = (void *)(uintptr_t)0x5678u;
    CHECK(handler->lpVtbl->QueryInterface(handler, &kIidMfMediaSource, &out_ptr) == HR_NOINTERFACE
        && out_ptr == NULL);

    // GetMaxNumberOfBytesRequiredForResolution checks.
    CHECK(handler->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(handler, NULL) == HR_POINTER);
    CHECK(handler->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(
        handler, (uint64_t *)ro_page) == HR_POINTER);
    CHECK(handler->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(
        handler, (uint64_t *)noaccess) == HR_POINTER);
    uint8_t odd_max[10];
    memset(odd_max, 0xCC, sizeof(odd_max));
    CHECK(handler->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(
        handler, (uint64_t *)(odd_max + 1)) == HR_OK);
    CHECK(odd_max[0] == 0xCC && odd_max[9] == 0xCC);
    CHECK(rd_u64(odd_max + 1) > 30ULL);

    // Forged COM header is rejected safely.
    ByteStreamHandlerObj forged;
    forged.lpVtbl = handler->lpVtbl;
    CHECK(forged.lpVtbl->AddRef(&forged) == 0u);
    CHECK(forged.lpVtbl->Release(&forged) == 0u);
    CHECK(forged.lpVtbl->QueryInterface(&forged, &kIidUnknown, &out_ptr) == HR_INVALIDARG);
    uint64_t tmp_max = 0;
    CHECK(forged.lpVtbl->GetMaxNumberOfBytesRequiredForResolution(&forged, &tmp_max)
        == HR_INVALIDARG);

    // ========================================================================
    // 2. Build a genuine ASF byte stream via mf.dll / mfplat.dll
    // ========================================================================
    static const BYTE kWaveFmt[18] = {
        1, 0, 1, 0,
        0x40, 0x1F, 0, 0,   // 8000 Hz
        0x80, 0x3E, 0, 0,   // 16000 B/s
        2, 0, 16, 0, 0, 0
    };
    static const BYTE kPcmPayload[24] = {
        0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87,
        0x98, 0xA9, 0xBA, 0xCB, 0xDC, 0xED, 0xFE, 0x0F,
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88
    };
    void *hglobal_stream = NULL;
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &hglobal_stream) == HR_OK && hglobal_stream != NULL);
    void *asf_bs_raw = NULL;
    CHECK(pMFCreateMFByteStreamOnStream(hglobal_stream, &asf_bs_raw) == HR_OK
        && asf_bs_raw != NULL);
    ByteStreamObj *asf_bs = (ByteStreamObj *)asf_bs_raw;
    ((UnkObj *)hglobal_stream)->lpVtbl->Release(hglobal_stream);

    void *sink = NULL;
    CHECK(pMFCreateASFMediaSink(asf_bs, &sink) == HR_OK && sink != NULL);
    void *ci = NULL;
    CHECK(((UnkObj *)sink)->lpVtbl->QueryInterface(sink, &kIidMfAsfContentInfo, &ci) == HR_OK
        && ci != NULL);
    void *profile = NULL;
    CHECK(pMFCreateASFProfile(&profile) == HR_OK && profile != NULL);
    void *mt = NULL;
    CHECK(pMFCreateMediaType(&mt) == HR_OK && mt != NULL);
    CHECK(pMFInitMediaTypeFromWaveFormatEx(mt, kWaveFmt, (UINT32)sizeof(kWaveFmt)) == HR_OK);

    void *sc = NULL;
    CHECK(((PFN_Slot2_ObjPtr)vslot(profile, 38))(profile, mt, &sc) == HR_OK && sc != NULL);
    CHECK(((PFN_Slot1_U32)vslot(sc, 35))(sc, 1u) == HR_OK);
    CHECK(((PFN_Slot1_Obj)vslot(profile, 36))(profile, sc) == HR_OK);
    CHECK(((PFN_Slot1_Obj)vslot(ci, 7))(ci, profile) == HR_OK);

    void *stream_sink = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vslot(sink, 8))(sink, 1u, &stream_sink) == HR_OK
        && stream_sink != NULL);
    void *in_sample = NULL;
    CHECK(pMFCreateSample(&in_sample) == HR_OK && in_sample != NULL);
    void *in_buf = NULL;
    CHECK(pMFCreateMemoryBuffer((DWORD)sizeof(kPcmPayload), &in_buf) == HR_OK && in_buf != NULL);
    BYTE *in_locked = NULL;
    CHECK(((PFN_Slot3_Lock)vslot(in_buf, 3))(in_buf, &in_locked, NULL, NULL) == HR_OK
        && in_locked != NULL);
    memcpy(in_locked, kPcmPayload, sizeof(kPcmPayload));
    CHECK(((PFN_Slot0)vslot(in_buf, 4))(in_buf) == HR_OK);
    CHECK(((PFN_Slot1_U32)vslot(in_buf, 6))(in_buf, (DWORD)sizeof(kPcmPayload)) == HR_OK);
    CHECK(((PFN_Slot1_Obj)vslot(in_sample, 42))(in_sample, in_buf) == HR_OK);
    CHECK(((PFN_Slot1_I64)vslot(in_sample, 36))(in_sample, 0LL) == HR_OK);
    int64_t expected_dur = ((int64_t)sizeof(kPcmPayload) * 10000000LL) / 16000LL;
    CHECK(((PFN_Slot1_I64)vslot(in_sample, 38))(in_sample, expected_dur) == HR_OK);
    CHECK(((PFN_Slot1_Obj)vslot(stream_sink, 10))(stream_sink, in_sample) == HR_OK);
    CHECK(((PFN_Slot2_ObjObj)vslot(sink, 12))(sink, NULL, NULL) == HR_OK); // BeginFinalize
    CHECK(((PFN_Slot0)vslot(sink, 11))(sink) == HR_OK);                    // Shutdown

    ((UnkObj *)in_buf)->lpVtbl->Release(in_buf);
    ((UnkObj *)in_sample)->lpVtbl->Release(in_sample);
    ((UnkObj *)stream_sink)->lpVtbl->Release(stream_sink);
    ((UnkObj *)sc)->lpVtbl->Release(sc);
    ((UnkObj *)mt)->lpVtbl->Release(mt);
    ((UnkObj *)profile)->lpVtbl->Release(profile);
    ((UnkObj *)ci)->lpVtbl->Release(ci);
    ((UnkObj *)sink)->lpVtbl->Release(sink);

    // Snapshot serialized ASF bytes for custom guest IMFByteStream tests.
    uint64_t asf_len = 0;
    CHECK(asf_bs->lpVtbl->GetLength(asf_bs, &asf_len) == HR_OK);
    CHECK(asf_len > 64ULL && asf_len < 1048576ULL);
    BYTE *asf_bytes = (BYTE *)HeapAlloc(GetProcessHeap(), 0u, (SIZE_T)asf_len);
    CHECK(asf_bytes != NULL);
    CHECK(asf_bs->lpVtbl->SetCurrentPosition(asf_bs, 0ULL) == HR_OK);
    ULONG read_total = 0u;
    CHECK(asf_bs->lpVtbl->Read(asf_bs, asf_bytes, (ULONG)asf_len, &read_total) == HR_OK);
    CHECK((uint64_t)read_total == asf_len);

    // ========================================================================
    // 3. Negative BeginCreateObject / EndCreateObject / CancelObjectCreation
    // ========================================================================
    CaptureCallback cap_cb;
    cap_cb.lpVtbl = &g_capture_cb_vtbl;
    cap_cb.refs = 1;
    cap_cb.event = CreateEventW(NULL, FALSE, FALSE, NULL);
    cap_cb.result = NULL;
    CHECK(cap_cb.event != NULL);

    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, NULL, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_POINTER);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, asf_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, NULL, NULL) == HR_POINTER);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, asf_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, (void **)ro_page, &cap_cb, NULL) == HR_POINTER);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, asf_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, (void **)noaccess, &cap_cb, NULL) == HR_POINTER);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, asf_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, (void **)handler, &cap_cb, NULL) == HR_POINTER);

    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, asf_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL | MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_MUTUALLY_EXCLUSIVE);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, asf_bs, NULL,
        MF_RESOLUTION_MEDIASOURCE_VAL | MF_RESOLUTION_IGNORE_EXTENSION_VAL
            | MF_RESOLUTION_KEEP_ALIVE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_MUTUALLY_EXCLUSIVE);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, asf_bs, NULL, MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_INVALIDARG);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, asf_bs, NULL, 0u,
        NULL, NULL, &cap_cb, NULL) == HR_INVALIDARG);

    // Unreadable or remote URL hints rejected.
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, asf_bs, (LPCWSTR)noaccess, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_POINTER);
    static const WCHAR *const kRemoteUrls[] = {
        L"http://example.com/clip.asf",
        L"https://example.com/clip.asf",
        L"mms://stream.local/clip.asf",
        L"\\\\server\\share\\clip.asf",
        L"file://remote/share/clip.asf",
    };
    for (size_t i = 0; i < sizeof(kRemoteUrls) / sizeof(kRemoteUrls[0]); ++i) {
        CHECK(handler->lpVtbl->BeginCreateObject(
            handler, asf_bs, kRemoteUrls[i], MF_RESOLUTION_MEDIASOURCE_VAL,
            NULL, NULL, &cap_cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);
    }

    // Passing own plugin as callback or byte stream is rejected.
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, asf_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, handler, NULL) == HR_INVALIDARG);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, handler, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_INVALIDARG);

    // Corrupt callback vtable (unmapped or non-executable data pointer).
    {
        ByteStreamVtbl forged_vtbl = g_guest_stream_vtbl;
        forged_vtbl.QueryInterface = borrowed_handler_qi;
        void *borrowed[] = { &forged_vtbl, handler };
        ULONG held = handler->lpVtbl->AddRef(handler);
        CHECK(handler->lpVtbl->BeginCreateObject(
            handler, borrowed, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
            NULL, NULL, &cap_cb, NULL) == HR_INVALIDARG);
        CHECK(handler->lpVtbl->Release(handler) == held - 1);

        CaptureCallback bad_cb = cap_cb;
        bad_cb.lpVtbl = (const AsyncCallbackVtbl *)noaccess;
        CHECK(handler->lpVtbl->BeginCreateObject(
            handler, asf_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
            NULL, NULL, &bad_cb, NULL) == HR_POINTER);

        static BYTE data_stub[32] = { 0xC3 };
        AsyncCallbackVtbl bad_vtbl = g_capture_cb_vtbl;
        bad_vtbl.Invoke = (HRESULT (STDMETHODCALLTYPE *)(void *, void *))(void *)data_stub;
        bad_cb.lpVtbl = &bad_vtbl;
        CHECK(handler->lpVtbl->BeginCreateObject(
            handler, asf_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
            NULL, NULL, &bad_cb, NULL) == HR_POINTER);
    }

    // Non-seekable guest byte stream rejected synchronously.
    GuestMemStream non_seekable;
    memset(&non_seekable, 0, sizeof(non_seekable));
    non_seekable.lpVtbl = &g_guest_stream_vtbl;
    non_seekable.refs = 1;
    non_seekable.caps = 1u; // readable only, not seekable
    non_seekable.data = asf_bytes;
    non_seekable.len = asf_len;
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, &non_seekable, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_NOT_SEEKABLE);

    // Null / unwritable EndCreateObject & CancelObjectCreation checks.
    DWORD kind_tmp = 0;
    void *obj_tmp = NULL;
    CHECK(handler->lpVtbl->EndCreateObject(handler, NULL, &kind_tmp, &obj_tmp) == HR_POINTER);
    CHECK(handler->lpVtbl->EndCreateObject(handler, &cap_cb, NULL, &obj_tmp) == HR_POINTER);
    CHECK(handler->lpVtbl->EndCreateObject(handler, &cap_cb, &kind_tmp, NULL) == HR_POINTER);
    CHECK(handler->lpVtbl->EndCreateObject(
        handler, &cap_cb, (DWORD *)ro_page, &obj_tmp) == HR_POINTER);
    CHECK(handler->lpVtbl->EndCreateObject(
        handler, &cap_cb, &kind_tmp, (void **)ro_page) == HR_POINTER);
    CHECK(handler->lpVtbl->CancelObjectCreation(handler, NULL) == HR_POINTER);
    CHECK(handler->lpVtbl->CancelObjectCreation(handler, &cap_cb) == HR_UNEXPECTED);

    // ========================================================================
    // 4. Positive async ASF resolution on native mfplat IMFByteStream
    // ========================================================================
    CHECK(asf_bs->lpVtbl->SetCurrentPosition(asf_bs, 1ULL) == HR_OK);

    StateObj state_obj;
    state_obj.lpVtbl = &g_state_vtbl;
    state_obj.refs = 1;

    uint8_t odd_url[128];
    copy_wide_odd(odd_url, sizeof(odd_url), L"file:///C:/media/sample.asf");
    uint8_t odd_cookie[10];
    memset(odd_cookie, 0x33, sizeof(odd_cookie));

    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, asf_bs, (LPCWSTR)(odd_url + 1), MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, (void **)(odd_cookie + 1), &cap_cb, &state_obj) == HR_OK);
    CHECK(odd_cookie[0] == 0x33 && odd_cookie[9] == 0x33);
    void *cookie = rd_ptr(odd_cookie + 1);
    CHECK(cookie != NULL);

    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    void *res1 = cap_cb.result;
    cap_cb.result = NULL;
    CHECK(res1 != NULL);

    // Verify IMFAsyncResult::GetStateNoAddRef (slot 7) preserved guest state.
    CHECK(((PFN_GetStateNoAddRef)vslot(res1, 7))(res1) == (void *)&state_obj);
    void *state_copy = NULL;
    CHECK(((HRESULT (STDMETHODCALLTYPE *)(void *, void **))vslot(res1, 3))(res1, &state_copy) == HR_OK);
    CHECK(state_copy == &state_obj);
    ((UnkObj *)state_copy)->lpVtbl->Release(state_copy);

    // Original stream cursor preserved at 1.
    uint64_t saved_pos = 0;
    CHECK(asf_bs->lpVtbl->GetCurrentPosition(asf_bs, &saved_pos) == HR_OK);
    CHECK(saved_pos == 1ULL);

    // Cross-owner EndCreateObject & CancelObjectCreation rejected.
    CHECK(other->lpVtbl->EndCreateObject(other, res1, &kind_tmp, &obj_tmp) == HR_UNEXPECTED);
    CHECK(other->lpVtbl->CancelObjectCreation(other, cookie) == HR_UNEXPECTED);

    // Overlapping EndCreateObject outputs rejected.
    uint8_t overlap_buf[16];
    CHECK(handler->lpVtbl->EndCreateObject(
        handler, res1, (DWORD *)overlap_buf, (void **)(overlap_buf + 2)) == HR_INVALIDARG);

    // Unaligned EndCreateObject succeeds and preserves canaries.
    uint8_t odd_kind[6];
    uint8_t odd_obj[10];
    memset(odd_kind, 0x77, sizeof(odd_kind));
    memset(odd_obj, 0x88, sizeof(odd_obj));
    CHECK(handler->lpVtbl->EndCreateObject(
        handler, res1, (DWORD *)(odd_kind + 1), (void **)(odd_obj + 1)) == HR_OK);
    CHECK(odd_kind[0] == 0x77 && odd_kind[5] == 0x77);
    CHECK(odd_obj[0] == 0x88 && odd_obj[9] == 0x88);
    CHECK(rd_u32(odd_kind + 1) == MF_OBJECT_MEDIASOURCE_VAL);
    void *src1 = rd_ptr(odd_obj + 1);
    CHECK(src1 != NULL);

    // Double EndCreateObject -> E_UNEXPECTED; late cancel -> MF_E_UNEXPECTED.
    CHECK(handler->lpVtbl->EndCreateObject(handler, res1, &kind_tmp, &obj_tmp) == HR_UNEXPECTED);
    CHECK(handler->lpVtbl->CancelObjectCreation(handler, cookie) == HR_MF_UNEXPECTED);
    ((UnkObj *)res1)->lpVtbl->Release(res1);
    ((UnkObj *)cookie)->lpVtbl->Release(cookie);
    wait_refs_eq(&state_obj.refs, 1);
    CHECK(InterlockedCompareExchange(&state_obj.refs, 1, 1) == 1);

    // Inspect presentation descriptor and read actual decoded PCM sample via SourceReader.
    void *src1_ms = NULL;
    void *src1_eg = NULL;
    CHECK(((UnkObj *)src1)->lpVtbl->QueryInterface(src1, &kIidMfMediaSource, &src1_ms) == HR_OK
        && src1_ms != NULL);
    CHECK(((UnkObj *)src1)->lpVtbl->QueryInterface(
        src1, &kIidMfMediaEventGenerator, &src1_eg) == HR_OK && src1_eg != NULL);
    ((UnkObj *)src1_eg)->lpVtbl->Release(src1_eg);

    void *pd1 = NULL;
    CHECK(((PFN_Slot1_Ptr)vslot(src1_ms, 8))(src1_ms, &pd1) == HR_OK && pd1 != NULL);
    DWORD sd_count = 0;
    CHECK(((PFN_Slot1_U32Ptr)vslot(pd1, 33))(pd1, &sd_count) == HR_OK && sd_count == 1u);
    WCHAR mime_buf[64];
    UINT32 mime_len = 0;
    memset(mime_buf, 0, sizeof(mime_buf));
    CHECK(((PFN_GetString)vslot(pd1, 12))(pd1, &kMfPdMimeType, mime_buf, 64u, &mime_len) == HR_OK);
    CHECK(wcscmp(mime_buf, L"video/x-ms-asf") == 0);
    ((UnkObj *)pd1)->lpVtbl->Release(pd1);

    void *reader = NULL;
    CHECK(pMFCreateSourceReaderFromMediaSource(src1_ms, NULL, &reader) == HR_OK && reader != NULL);
    DWORD actual_idx = 99u;
    DWORD stream_flags = 99u;
    int64_t sample_time = -1LL;
    void *out_sample = NULL;
    CHECK(((PFN_ReadSample)vslot(reader, 9))(
        reader, MF_SOURCE_READER_FIRST_AUDIO_STREAM_VAL, 0u,
        &actual_idx, &stream_flags, &sample_time, &out_sample) == HR_OK);
    CHECK(actual_idx == 0u && stream_flags == 0u && sample_time == 0LL && out_sample != NULL);

    int64_t got_dur = 0;
    CHECK(((PFN_Slot1_I64Ptr)vslot(out_sample, 37))(out_sample, &got_dur) == HR_OK);
    CHECK(got_dur == expected_dur);

    void *out_buf = NULL;
    CHECK(((PFN_Slot1_Ptr)vslot(out_sample, 41))(out_sample, &out_buf) == HR_OK
        && out_buf != NULL);
    BYTE *out_data = NULL;
    DWORD out_len = 0u;
    CHECK(((PFN_Slot3_Lock)vslot(out_buf, 3))(out_buf, &out_data, NULL, &out_len) == HR_OK);
    CHECK(out_data != NULL && out_len == (DWORD)sizeof(kPcmPayload));
    CHECK(memcmp(out_data, kPcmPayload, sizeof(kPcmPayload)) == 0);
    CHECK(((PFN_Slot0)vslot(out_buf, 4))(out_buf) == HR_OK);

    ((UnkObj *)out_buf)->lpVtbl->Release(out_buf);
    ((UnkObj *)out_sample)->lpVtbl->Release(out_sample);
    ((UnkObj *)reader)->lpVtbl->Release(reader);
    ((UnkObj *)src1_ms)->lpVtbl->Release(src1_ms);
    ((UnkObj *)src1)->lpVtbl->Release(src1);

    // ========================================================================
    // 5. Positive custom guest IMFByteStream + reentrant EndCreateObject +
    //    direct IMFMediaSource/IMFMediaStream sample delivery & tamper safety
    // ========================================================================
    GuestMemStream guest_asf;
    memset(&guest_asf, 0, sizeof(guest_asf));
    guest_asf.lpVtbl = &g_guest_stream_vtbl;
    guest_asf.refs = 1;
    guest_asf.caps = 1u | 4u; // readable | seekable
    guest_asf.data = asf_bytes;
    guest_asf.len = asf_len;
    guest_asf.pos = 3ULL;

    ReentrantCallback rcb;
    rcb.lpVtbl = &g_reentrant_cb_vtbl;
    rcb.refs = 1;
    rcb.event = CreateEventW(NULL, FALSE, FALSE, NULL);
    rcb.handler = handler;
    rcb.end_hr = HR_UNEXPECTED;
    rcb.obj_type = MF_OBJECT_INVALID_VAL;
    rcb.obj = NULL;
    CHECK(rcb.event != NULL);

    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, &guest_asf, L"clip.asf", MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &rcb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(rcb.event, 5000u) == WAIT_OBJECT_0);
    CHECK(rcb.end_hr == HR_OK && rcb.obj_type == MF_OBJECT_MEDIASOURCE_VAL && rcb.obj != NULL);
    CHECK(guest_asf.pos == 3ULL);
    wait_refs_eq(&rcb.refs, 1);
    CHECK(InterlockedCompareExchange(&rcb.refs, 1, 1) == 1);
    CloseHandle(rcb.event);

    void *src2 = rcb.obj;
    void *pd2 = NULL;
    CHECK(((PFN_Slot1_Ptr)vslot(src2, 8))(src2, &pd2) == HR_OK && pd2 != NULL);
    RawPropVariant empty_pv;
    memset(&empty_pv, 0, sizeof(empty_pv));
    CHECK(((PFN_Slot3_Start)vslot(src2, 9))(src2, pd2, &kGuidNull, &empty_pv) == HR_OK);

    // Drain ME_NEW_STREAM and ME_SOURCE_STARTED from IMFMediaSource.
    void *ev_new = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vslot(src2, 3))(src2, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_new) == HR_OK
        && ev_new != NULL);
    DWORD met = 0;
    CHECK(((PFN_Slot1_U32Ptr)vslot(ev_new, 33))(ev_new, &met) == HR_OK && met == ME_NEW_STREAM_VAL);
    RawPropVariant pv_stream;
    memset(&pv_stream, 0, sizeof(pv_stream));
    CHECK(((PFN_Slot1_Ptr)vslot(ev_new, 36))(ev_new, (void **)&pv_stream) == HR_OK);
    void *media_stream = (void *)(uintptr_t)pv_stream.v1;
    CHECK(media_stream != NULL);
    ((UnkObj *)media_stream)->lpVtbl->AddRef(media_stream);
    CHECK(pPropVariantClear(&pv_stream) == HR_OK);
    ((UnkObj *)ev_new)->lpVtbl->Release(ev_new);

    void *ev_started = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vslot(src2, 3))(src2, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_started) == HR_OK
        && ev_started != NULL);
    CHECK(((PFN_Slot1_U32Ptr)vslot(ev_started, 33))(ev_started, &met) == HR_OK
        && met == ME_SOURCE_STARTED_VAL);
    ((UnkObj *)ev_started)->lpVtbl->Release(ev_started);

    // Drain ME_STREAM_STARTED, then RequestSample -> ME_MEDIA_SAMPLE.
    void *ev_sstart = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vslot(media_stream, 3))(
        media_stream, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_sstart) == HR_OK && ev_sstart != NULL);
    CHECK(((PFN_Slot1_U32Ptr)vslot(ev_sstart, 33))(ev_sstart, &met) == HR_OK
        && met == ME_STREAM_STARTED_VAL);
    ((UnkObj *)ev_sstart)->lpVtbl->Release(ev_sstart);

    // Tamper guest_asf vtable BEFORE RequestSample: GuardedByteStream catches it with E_POINTER!
    guest_asf.lpVtbl = (const ByteStreamVtbl *)noaccess;
    CHECK(((PFN_Slot1_Obj)vslot(media_stream, 9))(media_stream, NULL) == HR_POINTER);
    // Restore valid vtable and verify normal RequestSample delivers exact PCM payload.
    guest_asf.lpVtbl = &g_guest_stream_vtbl;
    CHECK(((PFN_Slot1_Obj)vslot(media_stream, 9))(media_stream, NULL) == HR_OK);

    void *ev_samp = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vslot(media_stream, 3))(
        media_stream, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_samp) == HR_OK && ev_samp != NULL);
    CHECK(((PFN_Slot1_U32Ptr)vslot(ev_samp, 33))(ev_samp, &met) == HR_OK
        && met == ME_MEDIA_SAMPLE_VAL);
    RawPropVariant pv_samp;
    memset(&pv_samp, 0, sizeof(pv_samp));
    CHECK(((PFN_Slot1_Ptr)vslot(ev_samp, 36))(ev_samp, (void **)&pv_samp) == HR_OK);
    void *s2 = (void *)(uintptr_t)pv_samp.v1;
    CHECK(s2 != NULL);
    ((UnkObj *)s2)->lpVtbl->AddRef(s2);
    CHECK(pPropVariantClear(&pv_samp) == HR_OK);
    ((UnkObj *)ev_samp)->lpVtbl->Release(ev_samp);

    void *b2 = NULL;
    CHECK(((PFN_Slot1_Ptr)vslot(s2, 41))(s2, &b2) == HR_OK && b2 != NULL);
    BYTE *d2 = NULL;
    DWORD l2 = 0;
    CHECK(((PFN_Slot3_Lock)vslot(b2, 3))(b2, &d2, NULL, &l2) == HR_OK);
    CHECK(d2 != NULL && l2 == (DWORD)sizeof(kPcmPayload));
    CHECK(memcmp(d2, kPcmPayload, sizeof(kPcmPayload)) == 0);
    CHECK(((PFN_Slot0)vslot(b2, 4))(b2) == HR_OK);
    ((UnkObj *)b2)->lpVtbl->Release(b2);
    ((UnkObj *)s2)->lpVtbl->Release(s2);

    // State transitions: Pause -> Stop -> invalid Pause -> Shutdown -> double Shutdown.
    CHECK(((PFN_Slot0)vslot(src2, 11))(src2) == HR_OK);
    CHECK(((PFN_Slot0)vslot(src2, 10))(src2) == HR_OK);
    CHECK(((PFN_Slot0)vslot(src2, 11))(src2) == HR_MF_INVALID_STATE_TRANS);
    CHECK(((PFN_Slot0)vslot(src2, 12))(src2) == HR_OK);
    CHECK(((PFN_Slot0)vslot(src2, 12))(src2) == HR_MF_SHUTDOWN);

    ((UnkObj *)media_stream)->lpVtbl->Release(media_stream);
    ((UnkObj *)pd2)->lpVtbl->Release(pd2);
    ((UnkObj *)src2)->lpVtbl->Release(src2);
    wait_refs_eq(&guest_asf.refs, 1);
    CHECK(InterlockedCompareExchange(&guest_asf.refs, 1, 1) == 1);

    // ========================================================================
    // 6. Async negative container tests (non-ASF & truncated ASF header)
    // ========================================================================
    static const BYTE kNotAsf[48] = "NOT-AN-ASF-CONTAINER-HEADER-PAYLOAD-BYTES-0000!";
    GuestMemStream not_asf_stream;
    memset(&not_asf_stream, 0, sizeof(not_asf_stream));
    not_asf_stream.lpVtbl = &g_guest_stream_vtbl;
    not_asf_stream.refs = 1;
    not_asf_stream.caps = 1u | 4u;
    not_asf_stream.data = kNotAsf;
    not_asf_stream.len = sizeof(kNotAsf);

    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, &not_asf_stream, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    void *bad_res = cap_cb.result;
    cap_cb.result = NULL;
    CHECK(bad_res != NULL);
    kind_tmp = MF_OBJECT_MEDIASOURCE_VAL;
    obj_tmp = (void *)(uintptr_t)0x1234u;
    CHECK(handler->lpVtbl->EndCreateObject(handler, bad_res, &kind_tmp, &obj_tmp)
        == HR_MF_UNSUPPORTED_BS_TYPE);
    CHECK(kind_tmp == MF_OBJECT_INVALID_VAL && obj_tmp == NULL);
    ((UnkObj *)bad_res)->lpVtbl->Release(bad_res);
    wait_refs_eq(&not_asf_stream.refs, 1);
    CHECK(InterlockedCompareExchange(&not_asf_stream.refs, 1, 1) == 1);

    BYTE trunc_asf[64];
    memset(trunc_asf, 0, sizeof(trunc_asf));
    static const BYTE kAsfHeaderGuid[16] = {
        0x30u, 0x26u, 0xB2u, 0x75u, 0x8Eu, 0x66u, 0xCFu, 0x11u,
        0xA6u, 0xD9u, 0x00u, 0xAAu, 0x00u, 0x62u, 0xCEu, 0x6Cu
    };
    memcpy(trunc_asf, kAsfHeaderGuid, 16u);
    uint64_t bogus_hdr_len = 1024ULL;
    memcpy(trunc_asf + 16u, &bogus_hdr_len, sizeof(bogus_hdr_len));

    GuestMemStream trunc_stream;
    memset(&trunc_stream, 0, sizeof(trunc_stream));
    trunc_stream.lpVtbl = &g_guest_stream_vtbl;
    trunc_stream.refs = 1;
    trunc_stream.caps = 1u | 4u;
    trunc_stream.data = trunc_asf;
    trunc_stream.len = sizeof(trunc_asf);

    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, &trunc_stream, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    void *trunc_res = cap_cb.result;
    cap_cb.result = NULL;
    CHECK(trunc_res != NULL);
    kind_tmp = MF_OBJECT_MEDIASOURCE_VAL;
    obj_tmp = (void *)(uintptr_t)0x1234u;
    CHECK(handler->lpVtbl->EndCreateObject(handler, trunc_res, &kind_tmp, &obj_tmp)
        == HR_MF_ASF_INVALIDDATA);
    CHECK(kind_tmp == MF_OBJECT_INVALID_VAL && obj_tmp == NULL);
    ((UnkObj *)trunc_res)->lpVtbl->Release(trunc_res);
    wait_refs_eq(&trunc_stream.refs, 1);
    CHECK(InterlockedCompareExchange(&trunc_stream.refs, 1, 1) == 1);

    // ========================================================================
    // 7. Live CancelObjectCreation while worker is blocked in stream Read
    // ========================================================================
    {
        GuestMemStream blk;
        memset(&blk, 0, sizeof(blk));
        blk.lpVtbl = &g_guest_stream_vtbl;
        blk.refs = 1;
        blk.caps = 1u | 4u;
        blk.data = asf_bytes;
        blk.len = asf_len;
        blk.entered_read = CreateEventW(NULL, TRUE, FALSE, NULL);
        blk.release_read = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(blk.entered_read != NULL && blk.release_read != NULL);

        void *cancel_cookie = NULL;
        CHECK(handler->lpVtbl->BeginCreateObject(
            handler, &blk, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
            NULL, &cancel_cookie, &cap_cb, NULL) == HR_OK);
        CHECK(cancel_cookie != NULL);
        CHECK(WaitForSingleObject(blk.entered_read, 5000u) == WAIT_OBJECT_0);
        CHECK(handler->lpVtbl->CancelObjectCreation(handler, cancel_cookie) == HR_OK);
        CHECK(handler->lpVtbl->CancelObjectCreation(handler, cancel_cookie) == HR_MF_UNEXPECTED);
        SetEvent(blk.release_read);

        CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
        void *c_res = cap_cb.result;
        cap_cb.result = NULL;
        CHECK(c_res != NULL);
        kind_tmp = MF_OBJECT_MEDIASOURCE_VAL;
        obj_tmp = (void *)(uintptr_t)0x1234u;
        CHECK(handler->lpVtbl->EndCreateObject(handler, c_res, &kind_tmp, &obj_tmp)
            == HR_MF_OPERATION_CANCELLED);
        CHECK(kind_tmp == MF_OBJECT_INVALID_VAL && obj_tmp == NULL);
        ((UnkObj *)c_res)->lpVtbl->Release(c_res);
        ((UnkObj *)cancel_cookie)->lpVtbl->Release(cancel_cookie);
        wait_refs_eq(&blk.refs, 1);
        CHECK(InterlockedCompareExchange(&blk.refs, 1, 1) == 1);
        CloseHandle(blk.entered_read);
        CloseHandle(blk.release_read);
    }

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
            handler, asf_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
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
            handler, asf_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
            NULL, (void **)cookie_page, &h2, NULL) == HR_POINTER);
        VirtualFree(cookie_page, 0u, MEM_RELEASE);

        void *doomed_raw = NULL;
        CHECK(pMFCreateASFByteStreamPlugin(&kIidMfByteStreamHandler, &doomed_raw) == HR_OK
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
            doomed, asf_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
            NULL, NULL, &h3, NULL) == HR_OK);
        CHECK(WaitForSingleObject(h3.event, 5000u) == WAIT_OBJECT_0);
        wait_refs_eq(&h3.refs, 1);
        CHECK(InterlockedCompareExchange(&h3.refs, 1, 1) == 1);
        CloseHandle(h3.event);

        // GetParameters invalidates Invoke while keeping Release callable.
        AsyncCallbackVtbl changed = g_hostile_cb_vtbl;
        changed.Invoke = (HRESULT (STDMETHODCALLTYPE *)(void *, void *))noaccess;
        HostileCallback h4 = { &g_hostile_cb_vtbl, 1, 0, HOSTILE_CHANGE_INVOKE,
                               &changed, CreateEventW(NULL, FALSE, FALSE, NULL) };
        CHECK(h4.event != NULL);
        CHECK(handler->lpVtbl->BeginCreateObject(
            handler, asf_bs, NULL, MF_RESOLUTION_MEDIASOURCE_VAL,
            NULL, NULL, &h4, NULL) == HR_OK);
        CHECK(WaitForSingleObject(h4.event, 5000u) == WAIT_OBJECT_0);
        wait_refs_eq(&h4.refs, 1);
        CHECK(InterlockedCompareExchange(&h4.refs, 1, 1) == 1);
        CloseHandle(h4.event);
    }

    // Cleanup all resources and platform.
    HeapFree(GetProcessHeap(), 0u, asf_bytes);
    asf_bs->lpVtbl->Release(asf_bs);
    other->lpVtbl->Release(other);
    handler->lpVtbl->Release(handler);
    CloseHandle(cap_cb.event);
    VirtualFree(pair, 0u, MEM_RELEASE);
    VirtualFree(ro_page, 0u, MEM_RELEASE);

    CHECK(pMFShutdown() == HR_OK);
    puts("PASS zero_asf207");
    return 0;
}
