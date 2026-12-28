// Dynamic Win64 guest test for SHCore ordinal-only export #117
// (CreateRandomAccessStreamOnPlaceholderFile, 9 args):
//   HRESULT WINAPI CreateRandomAccessStreamOnPlaceholderFile(
//       LPCWSTR path, UINT32 access, UINT32 transaction,
//       IUnknown *remote, IUnknown *state, IUnknown *callback,
//       UINT32 flags, REFIID riid, void **ppv);
//
// Retail Win64 ABI and COM contracts statically verified against
// shcore.dll 10.0.26100.863 + shcore.pdb (RVA 0x787e0 -> 0x6e144, 0x2f018,
// 0x2f415 -> 0x763dc) and shell32.dll (caller RVA 0x3c207d, CFileChunkMap
// vtable RVA 0x67a248, completion state logic RVA 0x4742d4 / 0x4748a0 / 0x4749e0):
//   - Ordinal #117 only (no named export).
//   - Bounded subset: FileAccessMode_Read (0), TransactionType_None (0),
//     callback == NULL, flags == 0, live guest COM state/chunk-map/remote
//     providers, and a verified already-complete (FileCompletionState == 2,
//     GetFirstUncachedChunk length == 0) fully local backing file whose
//     IFileChunkMap::GetFileSize matches the exact actual file size.
//   - Verifies exact live guest IFileHandle passed to
//     IFilePlaceholderStateInternal::UpdatePlaceholderInformationAndGetChunkMap,
//     real local byte delivery through IRandomAccessStream / IInputStream,
//     rejection of unhydrated/mismatched/unsupported/invalid inputs,
//     exact COM reference counts, and same-thread reentry.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define GUARD_STRIDE        0x4000u
#define HR_OK               ((HRESULT)0x00000000L)
#define HR_RO_CLOSED        ((HRESULT)0x80000013L)
#define HR_NOTIMPL          ((HRESULT)0x80004001L)
#define HR_NOINTERFACE      ((HRESULT)0x80004002L)
#define HR_POINTER          ((HRESULT)0x80004003L)
#define HR_FAIL             ((HRESULT)0x80004005L)
#define HR_INVALIDARG       ((HRESULT)0x80070057L)
#define HR_CLOUD_FAIL       ((HRESULT)0x80070185L)

#define FILE_COMPLETION_UNKNOWN    0u
#define FILE_COMPLETION_INCOMPLETE 1u
#define FILE_COMPLETION_COMPLETE   2u

// Verified COM / WinRT IIDs
static const GUID k_IID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID k_IID_IInspectable = {
    0xaf86e2e0u, 0xb12du, 0x4c6au,
    { 0x9cu, 0x5au, 0xd7u, 0xaau, 0x65u, 0x10u, 0x1eu, 0x90u }
};
static const GUID k_IID_IFileHandle = {
    0x5e0ebc87u, 0xbeceu, 0x4f2au,
    { 0x8du, 0x36u, 0x36u, 0x73u, 0x75u, 0x8fu, 0x6cu, 0x55u }
};
static const GUID k_IID_IFilePlaceholderStateInternal = {
    0xc8b34e60u, 0x6ee3u, 0x4881u,
    { 0x91u, 0x38u, 0x6bu, 0x4fu, 0xb6u, 0xbfu, 0xb4u, 0x61u }
};
static const GUID k_IID_IFileChunkMap = {
    0x0095a475u, 0xf357u, 0x475cu,
    { 0xa5u, 0xb7u, 0xcbu, 0x18u, 0x3eu, 0x48u, 0xa1u, 0xbeu }
};
static const GUID k_IID_IStreamWithReadAtPosition = {
    0xae9d26fbu, 0x2297u, 0x4a4au,
    { 0x99u, 0x30u, 0x5eu, 0x4du, 0x91u, 0xf2u, 0x98u, 0x82u }
};
static const GUID k_IID_IFilePlaceholderCallback = {
    0x3bbe1335u, 0x5937u, 0x4ba2u,
    { 0xb4u, 0x2eu, 0x93u, 0xfcu, 0x3du, 0x62u, 0x27u, 0xd9u }
};
static const GUID k_IID_IRandomAccessStream = {
    0x905a0fe1u, 0xbc53u, 0x11dfu,
    { 0x8cu, 0x49u, 0x00u, 0x1eu, 0x4fu, 0xc6u, 0x86u, 0xdau }
};
static const GUID k_IID_IInputStream = {
    0x905a0fe2u, 0xbc53u, 0x11dfu,
    { 0x8cu, 0x49u, 0x00u, 0x1eu, 0x4fu, 0xc6u, 0x86u, 0xdau }
};
static const GUID k_IID_IBuffer = {
    0x905a0fe0u, 0xbc53u, 0x11dfu,
    { 0x8cu, 0x49u, 0x00u, 0x1eu, 0x4fu, 0xc6u, 0x86u, 0xdau }
};
static const GUID k_IID_IBufferByteAccess = {
    0x905a0fefu, 0xbc53u, 0x11dfu,
    { 0x8cu, 0x49u, 0x00u, 0x1eu, 0x4fu, 0xc6u, 0x86u, 0xdau }
};
static const GUID k_IID_IClosable = {
    0x30d5a829u, 0x7fa4u, 0x4026u,
    { 0x83u, 0xbbu, 0xd7u, 0x5bu, 0xaeu, 0x4eu, 0xa9u, 0x9eu }
};
static const GUID k_IID_IAsyncInfo = {
    0x00000036u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID k_IID_IAsyncOpProg_IBuffer_U32 = {
    0xd26b2819u, 0x897fu, 0x5c7du,
    { 0x84u, 0xd6u, 0x56u, 0xd7u, 0x96u, 0x56u, 0x14u, 0x31u }
};
static const GUID k_IID_Unsupported = {
    0x41504150u, 0x4150u, 0x4415u,
    { 0x84u, 0x15u, 0xaau, 0xbbu, 0xccu, 0xddu, 0xeeu, 0xffu }
};

typedef HRESULT (WINAPI *fn_CreateRasOnPlaceholderFile)(
    LPCWSTR path,
    UINT32 access,
    UINT32 transaction,
    void *remote,
    void *state,
    void *callback,
    UINT32 flags,
    const GUID *riid,
    void **ppv);

// ---------------------------------------------------------------------------
// Explicit Win64 COM / WinRT vtable layouts
// ---------------------------------------------------------------------------

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
} LOCAL_UNK_VTBL;

typedef struct {
    const LOCAL_UNK_VTBL *vtbl;
} LOCAL_UNK;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *Lock)(void *self, HANDLE *phFile);
    HRESULT (WINAPI *Unlock)(void *self);
    HRESULT (WINAPI *Duplicate)(void *self, void **ppDup);
} LOCAL_IFILEHANDLE_VTBL;

typedef struct {
    const LOCAL_IFILEHANDLE_VTBL *vtbl;
} LOCAL_IFILEHANDLE;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *GetIids)(void *self, ULONG *count, GUID **iids);
    HRESULT (WINAPI *GetRuntimeClassName)(void *self, void **name);
    HRESULT (WINAPI *GetTrustLevel)(void *self, int32_t *level);
    HRESULT (WINAPI *get_Size)(void *self, uint64_t *value);
    HRESULT (WINAPI *put_Size)(void *self, uint64_t value);
    HRESULT (WINAPI *GetInputStreamAt)(void *self, uint64_t position, void **stream);
    HRESULT (WINAPI *GetOutputStreamAt)(void *self, uint64_t position, void **stream);
    HRESULT (WINAPI *get_Position)(void *self, uint64_t *value);
    HRESULT (WINAPI *Seek)(void *self, uint64_t position);
    HRESULT (WINAPI *CloneStream)(void *self, void **stream);
    HRESULT (WINAPI *get_CanRead)(void *self, uint8_t *value);
    HRESULT (WINAPI *get_CanWrite)(void *self, uint8_t *value);
} LOCAL_RAS_VTBL;

typedef struct {
    const LOCAL_RAS_VTBL *vtbl;
} LOCAL_RAS;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *GetIids)(void *self, ULONG *count, GUID **iids);
    HRESULT (WINAPI *GetRuntimeClassName)(void *self, void **name);
    HRESULT (WINAPI *GetTrustLevel)(void *self, int32_t *level);
    HRESULT (WINAPI *ReadAsync)(void *self, void *buffer, uint32_t count, uint32_t options, void **op);
} LOCAL_INPUT_STREAM_VTBL;

typedef struct {
    const LOCAL_INPUT_STREAM_VTBL *vtbl;
} LOCAL_INPUT_STREAM;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *GetIids)(void *self, ULONG *count, GUID **iids);
    HRESULT (WINAPI *GetRuntimeClassName)(void *self, void **name);
    HRESULT (WINAPI *GetTrustLevel)(void *self, int32_t *level);
    HRESULT (WINAPI *Close)(void *self);
} LOCAL_CLOSABLE_VTBL;

typedef struct {
    const LOCAL_CLOSABLE_VTBL *vtbl;
} LOCAL_CLOSABLE;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *GetIids)(void *self, ULONG *count, GUID **iids);
    HRESULT (WINAPI *GetRuntimeClassName)(void *self, void **name);
    HRESULT (WINAPI *GetTrustLevel)(void *self, int32_t *level);
    HRESULT (WINAPI *get_Id)(void *self, uint32_t *id);
    HRESULT (WINAPI *get_Status)(void *self, int32_t *status);
    HRESULT (WINAPI *get_ErrorCode)(void *self, HRESULT *hr);
    HRESULT (WINAPI *Cancel)(void *self);
    HRESULT (WINAPI *Close)(void *self);
} LOCAL_ASYNC_INFO_VTBL;

typedef struct {
    const LOCAL_ASYNC_INFO_VTBL *vtbl;
} LOCAL_ASYNC_INFO;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *GetIids)(void *self, ULONG *count, GUID **iids);
    HRESULT (WINAPI *GetRuntimeClassName)(void *self, void **name);
    HRESULT (WINAPI *GetTrustLevel)(void *self, int32_t *level);
    HRESULT (WINAPI *put_Progress)(void *self, void *handler);
    HRESULT (WINAPI *get_Progress)(void *self, void **handler);
    HRESULT (WINAPI *put_Completed)(void *self, void *handler);
    HRESULT (WINAPI *get_Completed)(void *self, void **handler);
    HRESULT (WINAPI *GetResults)(void *self, void **result);
} LOCAL_ASYNC_BUF_VTBL;

typedef struct {
    const LOCAL_ASYNC_BUF_VTBL *vtbl;
} LOCAL_ASYNC_BUF;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *GetIids)(void *self, ULONG *count, GUID **iids);
    HRESULT (WINAPI *GetRuntimeClassName)(void *self, void **name);
    HRESULT (WINAPI *GetTrustLevel)(void *self, int32_t *level);
    HRESULT (WINAPI *get_Capacity)(void *self, uint32_t *value);
    HRESULT (WINAPI *get_Length)(void *self, uint32_t *value);
    HRESULT (WINAPI *put_Length)(void *self, uint32_t value);
} LOCAL_IBUFFER_VTBL;

typedef struct {
    const LOCAL_IBUFFER_VTBL *vtbl;
} LOCAL_IBUFFER;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *Buffer)(void *self, BYTE **value);
} LOCAL_IBBA_VTBL;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *ReadAtPosition)(void *self, uint64_t pos, void *pv, uint32_t cb, uint32_t *pcbRead);
} LOCAL_REMOTE_READ_VTBL;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *UpdatePlaceholderInformationAndGetChunkMap)(
        void *self, void *pFileHandle, const GUID *riid, void **ppv);
    HRESULT (WINAPI *SetFileComplete)(void *self, void *pFileHandle, BOOL fComplete);
} LOCAL_STATE_VTBL;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *GetFileSize)(void *self, uint64_t *pSize);
    HRESULT (WINAPI *GetFileCompletionState)(void *self, uint32_t *pState);
    HRESULT (WINAPI *SetFileCompletionState)(void *self, uint32_t state);
    HRESULT (WINAPI *GetFirstUncachedChunk)(
        void *self, uint64_t startOffset, uint64_t length, uint32_t flags,
        uint64_t *pUncachedStart, uint64_t *pUncachedLength);
    HRESULT (WINAPI *MarkChunkCached)(void *self, uint64_t startOffset, uint64_t length);
} LOCAL_CHUNK_MAP_VTBL;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *ShouldContinue)(void *self);
    HRESULT (WINAPI *OnProgress)(void *self, uint64_t completed, uint64_t total);
} LOCAL_CALLBACK_VTBL;

static int guid_eq(const GUID *a, const GUID *b) {
    return a != NULL && b != NULL && memcmp(a, b, sizeof(GUID)) == 0;
}

// ---------------------------------------------------------------------------
// Guest COM IBuffer + IBufferByteAccess (tear-off at distinct pointer offset)
// ---------------------------------------------------------------------------

typedef struct {
    const LOCAL_IBUFFER_VTBL *vtbl_buf;
    const LOCAL_IBBA_VTBL *vtbl_bba;
    LONG refs;
    BYTE *data;
    uint32_t capacity;
    uint32_t length;
    LONG buffer_calls;
} GUEST_BUFFER;

static GUEST_BUFFER *gbuf_from_bba(void *p) {
    return (GUEST_BUFFER *)((BYTE *)p - offsetof(GUEST_BUFFER, vtbl_bba));
}

static HRESULT WINAPI gbuf_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    GUEST_BUFFER *b = (GUEST_BUFFER *)self;
    if (guid_eq(riid, &k_IID_IUnknown) ||
        guid_eq(riid, &k_IID_IInspectable) ||
        guid_eq(riid, &k_IID_IBuffer)) {
        InterlockedIncrement(&b->refs);
        *ppv = &b->vtbl_buf;
        return HR_OK;
    }
    if (guid_eq(riid, &k_IID_IBufferByteAccess)) {
        InterlockedIncrement(&b->refs);
        *ppv = &b->vtbl_bba;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI gbuf_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GUEST_BUFFER *)self)->refs);
}

static ULONG WINAPI gbuf_release(void *self) {
    return (ULONG)InterlockedDecrement(&((GUEST_BUFFER *)self)->refs);
}

static HRESULT WINAPI gbuf_get_iids(void *self, ULONG *count, GUID **iids) {
    (void)self;
    if (!count || !iids) return HR_POINTER;
    *count = 0;
    *iids = NULL;
    return HR_NOTIMPL;
}

static HRESULT WINAPI gbuf_get_rcn(void *self, void **name) {
    (void)self;
    if (!name) return HR_POINTER;
    *name = NULL;
    return HR_NOTIMPL;
}

static HRESULT WINAPI gbuf_get_trust(void *self, int32_t *level) {
    (void)self;
    if (!level) return HR_POINTER;
    *level = 0;
    return HR_OK;
}

static HRESULT WINAPI gbuf_get_capacity(void *self, uint32_t *value) {
    if (!value) return HR_POINTER;
    *value = ((GUEST_BUFFER *)self)->capacity;
    return HR_OK;
}

static HRESULT WINAPI gbuf_get_length(void *self, uint32_t *value) {
    if (!value) return HR_POINTER;
    *value = ((GUEST_BUFFER *)self)->length;
    return HR_OK;
}

static HRESULT WINAPI gbuf_put_length(void *self, uint32_t value) {
    GUEST_BUFFER *b = (GUEST_BUFFER *)self;
    if (value > b->capacity) return HR_INVALIDARG;
    b->length = value;
    return HR_OK;
}

static HRESULT WINAPI gbuf_bba_qi(void *self, const GUID *riid, void **ppv) {
    return gbuf_qi(gbuf_from_bba(self), riid, ppv);
}

static ULONG WINAPI gbuf_bba_addref(void *self) {
    return gbuf_addref(gbuf_from_bba(self));
}

static ULONG WINAPI gbuf_bba_release(void *self) {
    return gbuf_release(gbuf_from_bba(self));
}

static HRESULT WINAPI gbuf_bba_buffer(void *self, BYTE **value) {
    if (!value) return HR_POINTER;
    GUEST_BUFFER *b = gbuf_from_bba(self);
    InterlockedIncrement(&b->buffer_calls);
    *value = b->data;
    return HR_OK;
}

static const LOCAL_IBUFFER_VTBL k_gbuf_vtbl = {
    gbuf_qi, gbuf_addref, gbuf_release,
    gbuf_get_iids, gbuf_get_rcn, gbuf_get_trust,
    gbuf_get_capacity, gbuf_get_length, gbuf_put_length
};

static const LOCAL_IBBA_VTBL k_gbba_vtbl = {
    gbuf_bba_qi, gbuf_bba_addref, gbuf_bba_release,
    gbuf_bba_buffer
};

static int read_input_stream_sync(
    LOCAL_INPUT_STREAM *in_stream,
    BYTE *dst,
    uint32_t dst_cap,
    uint32_t want,
    uint32_t *out_len)
{
    CHECK(in_stream != NULL && dst != NULL && out_len != NULL && want <= dst_cap);
    GUEST_BUFFER gbuf;
    memset(&gbuf, 0, sizeof(gbuf));
    gbuf.vtbl_buf = &k_gbuf_vtbl;
    gbuf.vtbl_bba = &k_gbba_vtbl;
    gbuf.refs = 1;
    gbuf.data = dst;
    gbuf.capacity = dst_cap;
    gbuf.length = 0u;

    void *op_raw = NULL;
    CHECK(in_stream->vtbl->ReadAsync(in_stream, &gbuf.vtbl_buf, want, 0u, &op_raw) == HR_OK);
    CHECK(op_raw != NULL);

    LOCAL_ASYNC_BUF *op = (LOCAL_ASYNC_BUF *)op_raw;
    void *info_raw = NULL;
    CHECK(op->vtbl->QueryInterface(op, &k_IID_IAsyncInfo, &info_raw) == HR_OK && info_raw != NULL);
    LOCAL_ASYNC_INFO *info = (LOCAL_ASYNC_INFO *)info_raw;
    int32_t status = -1;
    CHECK(info->vtbl->get_Status(info, &status) == HR_OK);
    CHECK(status == 1); // AsyncStatus::Completed
    info->vtbl->Release(info);

    void *typed_raw = NULL;
    CHECK(op->vtbl->QueryInterface(op, &k_IID_IAsyncOpProg_IBuffer_U32, &typed_raw) == HR_OK);
    CHECK(typed_raw != NULL);
    LOCAL_ASYNC_BUF *typed = (LOCAL_ASYNC_BUF *)typed_raw;

    void *res_buf_raw = NULL;
    CHECK(typed->vtbl->GetResults(typed, &res_buf_raw) == HR_OK && res_buf_raw != NULL);
    LOCAL_IBUFFER *res_buf = (LOCAL_IBUFFER *)res_buf_raw;

    uint32_t got_len = 0xFFFFFFFFu;
    CHECK(res_buf->vtbl->get_Length(res_buf, &got_len) == HR_OK);
    CHECK(got_len <= want);
    if (res_buf_raw != (void *)&gbuf.vtbl_buf && got_len > 0u) {
        // Handle compliant implementations that return a fresh IBuffer instead of the input one.
        void *bba_raw = NULL;
        CHECK(res_buf->vtbl->QueryInterface(res_buf, &k_IID_IBufferByteAccess, &bba_raw) == HR_OK);
        CHECK(bba_raw != NULL);
        const LOCAL_IBBA_VTBL *const *bba = (const LOCAL_IBBA_VTBL *const *)bba_raw;
        BYTE *src_bytes = NULL;
        CHECK((*bba)->Buffer(bba_raw, &src_bytes) == HR_OK && src_bytes != NULL);
        memcpy(dst, src_bytes, got_len);
        (*bba)->Release(bba_raw);
    }

    res_buf->vtbl->Release(res_buf);
    typed->vtbl->Release(typed);
    CHECK(op->vtbl->Release(op) == 0u);
    CHECK(gbuf.refs == 1);

    *out_len = got_len;
    return 0;
}

// ---------------------------------------------------------------------------
// Guest COM IStreamWithReadAtPosition (outer IUnknown + distinct tear-off)
// ---------------------------------------------------------------------------

typedef struct {
    const LOCAL_UNK_VTBL *vtbl_unk;
    const LOCAL_REMOTE_READ_VTBL *vtbl_read;
    LONG refs;
    int support_iface;
    LONG qi_calls;
    LONG qi_matched;
    LONG read_at_pos_calls;
} GUEST_REMOTE;

static GUEST_REMOTE *gremote_from_read(void *p) {
    return (GUEST_REMOTE *)((BYTE *)p - offsetof(GUEST_REMOTE, vtbl_read));
}

static HRESULT WINAPI gremote_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    GUEST_REMOTE *r = (GUEST_REMOTE *)self;
    InterlockedIncrement(&r->qi_calls);
    if (guid_eq(riid, &k_IID_IUnknown)) {
        InterlockedIncrement(&r->refs);
        *ppv = &r->vtbl_unk;
        return HR_OK;
    }
    if (r->support_iface && guid_eq(riid, &k_IID_IStreamWithReadAtPosition)) {
        InterlockedIncrement(&r->qi_matched);
        InterlockedIncrement(&r->refs);
        *ppv = &r->vtbl_read;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI gremote_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GUEST_REMOTE *)self)->refs);
}

static ULONG WINAPI gremote_release(void *self) {
    return (ULONG)InterlockedDecrement(&((GUEST_REMOTE *)self)->refs);
}

static HRESULT WINAPI gremote_r_qi(void *self, const GUID *riid, void **ppv) {
    return gremote_qi(gremote_from_read(self), riid, ppv);
}

static ULONG WINAPI gremote_r_addref(void *self) {
    return gremote_addref(gremote_from_read(self));
}

static ULONG WINAPI gremote_r_release(void *self) {
    return gremote_release(gremote_from_read(self));
}

static HRESULT WINAPI gremote_read_at_pos(
    void *self, uint64_t pos, void *pv, uint32_t cb, uint32_t *pcbRead)
{
    (void)pos;
    (void)pv;
    (void)cb;
    GUEST_REMOTE *r = gremote_from_read(self);
    InterlockedIncrement(&r->read_at_pos_calls);
    if (pcbRead) *pcbRead = 0u;
    // Never supply remote/cloud bytes: this bounded subset only allows fully local files.
    return HR_NOTIMPL;
}

static const LOCAL_UNK_VTBL k_gremote_unk_vtbl = {
    gremote_qi, gremote_addref, gremote_release
};
static const LOCAL_REMOTE_READ_VTBL k_gremote_read_vtbl = {
    gremote_r_qi, gremote_r_addref, gremote_r_release, gremote_read_at_pos
};

// ---------------------------------------------------------------------------
// Guest COM IFileChunkMap (outer IUnknown + distinct tear-off)
// ---------------------------------------------------------------------------

typedef struct GUEST_CHUNK_MAP GUEST_CHUNK_MAP;
typedef int (*reenter_hook_fn)(void *ctx);

struct GUEST_CHUNK_MAP {
    const LOCAL_UNK_VTBL *vtbl_unk;
    const LOCAL_CHUNK_MAP_VTBL *vtbl_map;
    LONG refs;
    int support_iface;
    uint64_t reported_size;
    uint32_t completion_state;
    uint64_t uncached_start;
    uint64_t uncached_len;
    HRESULT size_hr;
    HRESULT state_hr;
    HRESULT uncached_hr;
    LONG get_size_calls;
    LONG get_state_calls;
    LONG slot5_calls;
    LONG get_uncached_calls;
    LONG slot7_calls;
    uint64_t last_uncached_query_start;
    uint64_t last_uncached_query_len;
    uint32_t last_uncached_query_flags;
    reenter_hook_fn reenter_in_state;
    void *reenter_state_ctx;
    int reenter_state_rc;
    reenter_hook_fn reenter_in_uncached;
    void *reenter_uncached_ctx;
    int reenter_uncached_rc;
};

static GUEST_CHUNK_MAP *gmap_from_iface(void *p) {
    return (GUEST_CHUNK_MAP *)((BYTE *)p - offsetof(GUEST_CHUNK_MAP, vtbl_map));
}

static HRESULT WINAPI gmap_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    GUEST_CHUNK_MAP *m = (GUEST_CHUNK_MAP *)self;
    if (guid_eq(riid, &k_IID_IUnknown)) {
        InterlockedIncrement(&m->refs);
        *ppv = &m->vtbl_unk;
        return HR_OK;
    }
    if (m->support_iface && guid_eq(riid, &k_IID_IFileChunkMap)) {
        InterlockedIncrement(&m->refs);
        *ppv = &m->vtbl_map;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI gmap_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GUEST_CHUNK_MAP *)self)->refs);
}

static ULONG WINAPI gmap_release(void *self) {
    return (ULONG)InterlockedDecrement(&((GUEST_CHUNK_MAP *)self)->refs);
}

static HRESULT WINAPI gmap_m_qi(void *self, const GUID *riid, void **ppv) {
    return gmap_qi(gmap_from_iface(self), riid, ppv);
}

static ULONG WINAPI gmap_m_addref(void *self) {
    return gmap_addref(gmap_from_iface(self));
}

static ULONG WINAPI gmap_m_release(void *self) {
    return gmap_release(gmap_from_iface(self));
}

static HRESULT WINAPI gmap_get_file_size(void *self, uint64_t *pSize) {
    if (!pSize) return HR_POINTER;
    GUEST_CHUNK_MAP *m = gmap_from_iface(self);
    InterlockedIncrement(&m->get_size_calls);
    *pSize = 0u;
    if (m->size_hr < 0) return m->size_hr;
    *pSize = m->reported_size;
    return HR_OK;
}

static HRESULT WINAPI gmap_get_completion_state(void *self, uint32_t *pState) {
    if (!pState) return HR_POINTER;
    GUEST_CHUNK_MAP *m = gmap_from_iface(self);
    InterlockedIncrement(&m->get_state_calls);
    *pState = 0u;
    if (m->reenter_in_state != NULL) {
        reenter_hook_fn fn = m->reenter_in_state;
        m->reenter_in_state = NULL;
        m->reenter_state_rc = fn(m->reenter_state_ctx);
    }
    if (m->state_hr < 0) return m->state_hr;
    *pState = m->completion_state;
    return HR_OK;
}

static HRESULT WINAPI gmap_set_completion_state(void *self, uint32_t state) {
    (void)state;
    GUEST_CHUNK_MAP *m = gmap_from_iface(self);
    InterlockedIncrement(&m->slot5_calls);
    return HR_NOTIMPL;
}

static HRESULT WINAPI gmap_get_first_uncached(
    void *self,
    uint64_t startOffset,
    uint64_t length,
    uint32_t flags,
    uint64_t *pUncachedStart,
    uint64_t *pUncachedLength)
{
    if (!pUncachedStart || !pUncachedLength) return HR_POINTER;
    GUEST_CHUNK_MAP *m = gmap_from_iface(self);
    InterlockedIncrement(&m->get_uncached_calls);
    m->last_uncached_query_start = startOffset;
    m->last_uncached_query_len = length;
    m->last_uncached_query_flags = flags;
    *pUncachedStart = 0u;
    *pUncachedLength = 0u;
    if (m->reenter_in_uncached != NULL) {
        reenter_hook_fn fn = m->reenter_in_uncached;
        m->reenter_in_uncached = NULL;
        m->reenter_uncached_rc = fn(m->reenter_uncached_ctx);
    }
    if (m->uncached_hr < 0) return m->uncached_hr;
    *pUncachedStart = m->uncached_start;
    *pUncachedLength = m->uncached_len;
    return HR_OK;
}

static HRESULT WINAPI gmap_mark_cached(void *self, uint64_t startOffset, uint64_t length) {
    (void)startOffset;
    (void)length;
    GUEST_CHUNK_MAP *m = gmap_from_iface(self);
    InterlockedIncrement(&m->slot7_calls);
    return HR_NOTIMPL;
}

static const LOCAL_UNK_VTBL k_gmap_unk_vtbl = {
    gmap_qi, gmap_addref, gmap_release
};
static const LOCAL_CHUNK_MAP_VTBL k_gmap_iface_vtbl = {
    gmap_m_qi, gmap_m_addref, gmap_m_release,
    gmap_get_file_size, gmap_get_completion_state,
    gmap_set_completion_state, gmap_get_first_uncached,
    gmap_mark_cached
};

// ---------------------------------------------------------------------------
// Guest COM IFilePlaceholderStateInternal (outer IUnknown + distinct tear-off)
// ---------------------------------------------------------------------------

typedef struct {
    const LOCAL_UNK_VTBL *vtbl_unk;
    const LOCAL_STATE_VTBL *vtbl_state;
    LONG refs;
    int support_iface;
    GUEST_CHUNK_MAP *chunk_map;
    HRESULT update_hr;
    int return_null_map;
    const BYTE *expected_bytes;
    DWORD expected_len;
    LONG qi_calls;
    LONG qi_matched;
    LONG update_calls;
    LONG set_complete_calls;
    int fh_verified;
    LOCAL_IFILEHANDLE **retain;
    int riid_verified;
    reenter_hook_fn reenter_in_update;
    void *reenter_update_ctx;
    int reenter_update_rc;
} GUEST_STATE;

static GUEST_STATE *gstate_from_iface(void *p) {
    return (GUEST_STATE *)((BYTE *)p - offsetof(GUEST_STATE, vtbl_state));
}

static HRESULT WINAPI gstate_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    GUEST_STATE *s = (GUEST_STATE *)self;
    InterlockedIncrement(&s->qi_calls);
    if (guid_eq(riid, &k_IID_IUnknown)) {
        InterlockedIncrement(&s->refs);
        *ppv = &s->vtbl_unk;
        return HR_OK;
    }
    if (s->support_iface && guid_eq(riid, &k_IID_IFilePlaceholderStateInternal)) {
        InterlockedIncrement(&s->qi_matched);
        InterlockedIncrement(&s->refs);
        *ppv = &s->vtbl_state;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI gstate_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GUEST_STATE *)self)->refs);
}

static ULONG WINAPI gstate_release(void *self) {
    return (ULONG)InterlockedDecrement(&((GUEST_STATE *)self)->refs);
}

static HRESULT WINAPI gstate_s_qi(void *self, const GUID *riid, void **ppv) {
    return gstate_qi(gstate_from_iface(self), riid, ppv);
}

static ULONG WINAPI gstate_s_addref(void *self) {
    return gstate_addref(gstate_from_iface(self));
}

static ULONG WINAPI gstate_s_release(void *self) {
    return gstate_release(gstate_from_iface(self));
}

static int verify_live_file_handle(void *pFileHandle, const BYTE *expected, DWORD expected_len) {
    if (!pFileHandle) return 0;
    LOCAL_IFILEHANDLE *fh = (LOCAL_IFILEHANDLE *)pFileHandle;

    // Verify genuine COM identity for IFileHandle and IUnknown.
    void *fh_qi = NULL;
    if (fh->vtbl->QueryInterface(fh, &k_IID_IFileHandle, &fh_qi) != HR_OK || fh_qi == NULL) {
        return 0;
    }
    LOCAL_IFILEHANDLE *fh2 = (LOCAL_IFILEHANDLE *)fh_qi;
    void *unk_qi = NULL;
    if (fh2->vtbl->QueryInterface(fh2, &k_IID_IUnknown, &unk_qi) != HR_OK || unk_qi == NULL) {
        fh2->vtbl->Release(fh2);
        return 0;
    }
    LOCAL_UNK *unk = (LOCAL_UNK *)unk_qi;
    unk->vtbl->Release(unk);

    // Lock the handle and verify exact Win32 file size and bytes on disk.
    HANDLE h = INVALID_HANDLE_VALUE;
    if (fh2->vtbl->Lock(fh2, &h) != HR_OK || h == NULL || h == INVALID_HANDLE_VALUE) {
        fh2->vtbl->Release(fh2);
        return 0;
    }

    int ok = 1;
    LARGE_INTEGER fsize;
    fsize.QuadPart = -1;
    if (!GetFileSizeEx(h, &fsize) || fsize.QuadPart != (LONGLONG)expected_len) {
        ok = 0;
    }

    LARGE_INTEGER zero;
    zero.QuadPart = 0;
    if (ok && expected_len > 0u) {
        BYTE probe[256];
        DWORD nread = 0u;
        if (expected_len > (DWORD)sizeof(probe) ||
            !SetFilePointerEx(h, zero, NULL, FILE_BEGIN) ||
            !ReadFile(h, probe, expected_len, &nread, NULL) ||
            nread != expected_len ||
            (expected != NULL && memcmp(probe, expected, expected_len) != 0)) {
            ok = 0;
        }
        if (!SetFilePointerEx(h, zero, NULL, FILE_BEGIN)) {
            ok = 0;
        }
    }

    if (fh2->vtbl->Unlock(fh2) != HR_OK) {
        ok = 0;
    }
    fh2->vtbl->Release(fh2);
    return ok;
}

static HRESULT WINAPI gstate_update_and_get_map(
    void *self, void *pFileHandle, const GUID *riid, void **ppv)
{
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;

    GUEST_STATE *s = gstate_from_iface(self);
    InterlockedIncrement(&s->update_calls);
    s->riid_verified = guid_eq(riid, &k_IID_IFileChunkMap) ? 1 : 0;
    s->fh_verified = verify_live_file_handle(pFileHandle, s->expected_bytes, s->expected_len);
    if (s->fh_verified && s->retain) {
        LOCAL_IFILEHANDLE *fh = (LOCAL_IFILEHANDLE *)pFileHandle;
        fh->vtbl->AddRef(fh);
        *s->retain = fh;
    }

    if (s->reenter_in_update != NULL) {
        reenter_hook_fn fn = s->reenter_in_update;
        s->reenter_in_update = NULL;
        s->reenter_update_rc = fn(s->reenter_update_ctx);
    }

    if (s->update_hr < 0) return s->update_hr;
    if (s->return_null_map) return HR_OK;
    if (!s->chunk_map) return HR_FAIL;
    return gmap_qi(&s->chunk_map->vtbl_unk, riid, ppv);
}

static HRESULT WINAPI gstate_set_file_complete(void *self, void *pFileHandle, BOOL fComplete) {
    (void)pFileHandle;
    (void)fComplete;
    GUEST_STATE *s = gstate_from_iface(self);
    InterlockedIncrement(&s->set_complete_calls);
    return HR_NOTIMPL;
}

static const LOCAL_UNK_VTBL k_gstate_unk_vtbl = {
    gstate_qi, gstate_addref, gstate_release
};
static const LOCAL_STATE_VTBL k_gstate_iface_vtbl = {
    gstate_s_qi, gstate_s_addref, gstate_s_release,
    gstate_update_and_get_map, gstate_set_file_complete
};

// ---------------------------------------------------------------------------
// Guest COM IFilePlaceholderCallback (for non-NULL callback rejection checks)
// ---------------------------------------------------------------------------

typedef struct {
    const LOCAL_UNK_VTBL *vtbl_unk;
    const LOCAL_CALLBACK_VTBL *vtbl_cb;
    LONG refs;
    LONG cb_calls;
} GUEST_CALLBACK;

static GUEST_CALLBACK *gcb_from_iface(void *p) {
    return (GUEST_CALLBACK *)((BYTE *)p - offsetof(GUEST_CALLBACK, vtbl_cb));
}

static HRESULT WINAPI gcb_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    GUEST_CALLBACK *c = (GUEST_CALLBACK *)self;
    if (guid_eq(riid, &k_IID_IUnknown)) {
        InterlockedIncrement(&c->refs);
        *ppv = &c->vtbl_unk;
        return HR_OK;
    }
    if (guid_eq(riid, &k_IID_IFilePlaceholderCallback)) {
        InterlockedIncrement(&c->refs);
        *ppv = &c->vtbl_cb;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI gcb_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GUEST_CALLBACK *)self)->refs);
}

static ULONG WINAPI gcb_release(void *self) {
    return (ULONG)InterlockedDecrement(&((GUEST_CALLBACK *)self)->refs);
}

static HRESULT WINAPI gcb_c_qi(void *self, const GUID *riid, void **ppv) {
    return gcb_qi(gcb_from_iface(self), riid, ppv);
}

static ULONG WINAPI gcb_c_addref(void *self) {
    return gcb_addref(gcb_from_iface(self));
}

static ULONG WINAPI gcb_c_release(void *self) {
    return gcb_release(gcb_from_iface(self));
}

static HRESULT WINAPI gcb_should_continue(void *self) {
    InterlockedIncrement(&gcb_from_iface(self)->cb_calls);
    return HR_NOTIMPL;
}

static HRESULT WINAPI gcb_on_progress(void *self, uint64_t completed, uint64_t total) {
    (void)completed;
    (void)total;
    InterlockedIncrement(&gcb_from_iface(self)->cb_calls);
    return HR_NOTIMPL;
}

static const LOCAL_UNK_VTBL k_gcb_unk_vtbl = {
    gcb_qi, gcb_addref, gcb_release
};
static const LOCAL_CALLBACK_VTBL k_gcb_iface_vtbl = {
    gcb_c_qi, gcb_c_addref, gcb_c_release,
    gcb_should_continue, gcb_on_progress
};

// ---------------------------------------------------------------------------
// Helpers to initialize guest COM bundles and local test files
// ---------------------------------------------------------------------------

static void init_guest_bundle(
    GUEST_REMOTE *remote,
    GUEST_STATE *state,
    GUEST_CHUNK_MAP *map,
    const BYTE *expected_bytes,
    DWORD expected_len)
{
    memset(remote, 0, sizeof(*remote));
    remote->vtbl_unk = &k_gremote_unk_vtbl;
    remote->vtbl_read = &k_gremote_read_vtbl;
    remote->refs = 1;
    remote->support_iface = 1;

    memset(map, 0, sizeof(*map));
    map->vtbl_unk = &k_gmap_unk_vtbl;
    map->vtbl_map = &k_gmap_iface_vtbl;
    map->refs = 1;
    map->support_iface = 1;
    map->reported_size = (uint64_t)expected_len;
    map->completion_state = FILE_COMPLETION_COMPLETE;
    map->uncached_start = 0u;
    map->uncached_len = 0u;
    map->size_hr = HR_OK;
    map->state_hr = HR_OK;
    map->uncached_hr = HR_OK;

    memset(state, 0, sizeof(*state));
    state->vtbl_unk = &k_gstate_unk_vtbl;
    state->vtbl_state = &k_gstate_iface_vtbl;
    state->refs = 1;
    state->support_iface = 1;
    state->chunk_map = map;
    state->update_hr = HR_OK;
    state->expected_bytes = expected_bytes;
    state->expected_len = expected_len;
}

static BOOL write_local_file(const WCHAR *path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0u, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    BOOL ok = TRUE;
    if (len > 0u) {
        DWORD written = 0u;
        ok = WriteFile(h, data, len, &written, NULL) && written == len;
    }
    if (!CloseHandle(h)) ok = FALSE;
    return ok;
}

static BOOL verify_local_file_unchanged(const WCHAR *path, const BYTE *expected, DWORD len) {
    HANDLE h = CreateFileW(
        path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    LARGE_INTEGER sz;
    sz.QuadPart = -1;
    BOOL ok = GetFileSizeEx(h, &sz) && sz.QuadPart == (LONGLONG)len;
    if (ok && len > 0u) {
        BYTE buf[256];
        DWORD nread = 0u;
        ok = len <= (DWORD)sizeof(buf)
            && ReadFile(h, buf, len, &nread, NULL)
            && nread == len
            && memcmp(buf, expected, len) == 0;
    }
    if (!CloseHandle(h)) ok = FALSE;
    return ok;
}

// ---------------------------------------------------------------------------
// Reentry hook context and callbacks
// ---------------------------------------------------------------------------

typedef struct {
    fn_CreateRasOnPlaceholderFile fn;
    const WCHAR *path;
    const BYTE *expected_bytes;
    DWORD expected_len;
    int also_test_rejected_nested;
} REENTER_CTX;

static int reenter_open_and_read(void *raw_ctx) {
    REENTER_CTX *ctx = (REENTER_CTX *)raw_ctx;
    GUEST_REMOTE r_in;
    GUEST_STATE s_in;
    GUEST_CHUNK_MAP m_in;

    if (ctx->also_test_rejected_nested) {
        // First exercise a rejected nested unhydrated call to prove clean rollback.
        init_guest_bundle(&r_in, &s_in, &m_in, ctx->expected_bytes, ctx->expected_len);
        m_in.completion_state = FILE_COMPLETION_INCOMPLETE;
        void *bad_ras = (void *)(uintptr_t)0x1234ULL;
        HRESULT hr_bad = ctx->fn(
            ctx->path, 0u, 0u, &r_in.vtbl_unk, &s_in.vtbl_unk, NULL, 0u,
            &k_IID_IRandomAccessStream, &bad_ras);
        CHECK(FAILED(hr_bad) && bad_ras == NULL);
        CHECK(r_in.refs == 1 && s_in.refs == 1 && m_in.refs == 1);
        CHECK(r_in.read_at_pos_calls == 0);
    }

    init_guest_bundle(&r_in, &s_in, &m_in, ctx->expected_bytes, ctx->expected_len);
    void *ras_raw = NULL;
    HRESULT hr = ctx->fn(
        ctx->path, 0u, 0u, &r_in.vtbl_unk, &s_in.vtbl_unk, NULL, 0u,
        &k_IID_IRandomAccessStream, &ras_raw);
    CHECK(hr == HR_OK && ras_raw != NULL);
    CHECK(s_in.update_calls == 1 && s_in.riid_verified == 1 && s_in.fh_verified == 1);
    CHECK(r_in.qi_matched >= 1 && r_in.read_at_pos_calls == 0);
    CHECK(m_in.get_size_calls >= 1 && m_in.get_state_calls >= 1);
    if (ctx->expected_len > 0u) {
        CHECK(m_in.get_uncached_calls >= 1);
    }

    LOCAL_RAS *ras = (LOCAL_RAS *)ras_raw;
    uint64_t size = 0u;
    CHECK(ras->vtbl->get_Size(ras, &size) == HR_OK && size == (uint64_t)ctx->expected_len);

    void *in_raw = NULL;
    CHECK(ras->vtbl->QueryInterface(ras, &k_IID_IInputStream, &in_raw) == HR_OK && in_raw != NULL);
    LOCAL_INPUT_STREAM *in_s = (LOCAL_INPUT_STREAM *)in_raw;

    BYTE got_bytes[128];
    memset(got_bytes, 0xCC, sizeof(got_bytes));
    uint32_t got_len = 0u;
    CHECK(ctx->expected_len <= (DWORD)sizeof(got_bytes));
    CHECK(read_input_stream_sync(in_s, got_bytes, (uint32_t)sizeof(got_bytes), ctx->expected_len, &got_len) == 0);
    CHECK(got_len == ctx->expected_len);
    if (ctx->expected_len > 0u) {
        CHECK(memcmp(got_bytes, ctx->expected_bytes, ctx->expected_len) == 0);
    }

    in_s->vtbl->Release(in_s);
    CHECK(ras->vtbl->Release(ras) == 0u);
    CHECK(r_in.refs == 1 && s_in.refs == 1 && m_in.refs == 1);
    CHECK(r_in.read_at_pos_calls == 0);
    return 0;
}

int main(void) {
    HMODULE shcore = LoadLibraryA("shcore.dll");
    CHECK(shcore != NULL && is_port_builtin(shcore));

    // Ordinal #117 only (no named export in retail shcore.dll).
    fn_CreateRasOnPlaceholderFile pOrd117 =
        (fn_CreateRasOnPlaceholderFile)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(117));
    CHECK(pOrd117 != NULL);
    CHECK(GetProcAddress(shcore, "CreateRandomAccessStreamOnPlaceholderFile") == NULL);

    // Prepare isolated guest temporary directory under C:\... (zero host paths).
    WCHAR tmp_root[MAX_PATH];
    memset(tmp_root, 0, sizeof(tmp_root));
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_root);
    CHECK(tlen >= 3u && tlen < MAX_PATH - 96u);
    CHECK((tmp_root[0] == L'C' || tmp_root[0] == L'c')
        && tmp_root[1] == L':' && tmp_root[2] == L'\\');
    if (tmp_root[tlen - 1u] != L'\\') {
        tmp_root[tlen] = L'\\';
        tmp_root[tlen + 1u] = 0;
    }

    WCHAR work_dir[MAX_PATH];
    BOOL created_dir = FALSE;
    DWORD pid = GetCurrentProcessId();
    DWORD tick = GetTickCount();
    for (DWORD attempt = 0u; attempt < 32u; ++attempt) {
        int n = swprintf(
            work_dir, MAX_PATH, L"%lszp415_%lu_%lu_%lu",
            tmp_root, (unsigned long)pid, (unsigned long)tick, (unsigned long)attempt);
        CHECK(n > 0 && (size_t)n < MAX_PATH - 48u);
        if (CreateDirectoryW(work_dir, NULL)) {
            created_dir = TRUE;
            break;
        }
        CHECK(GetLastError() == ERROR_ALREADY_EXISTS);
    }
    CHECK(created_dir);

    WCHAR file_a[MAX_PATH];
    WCHAR file_b[MAX_PATH];
    WCHAR file_empty[MAX_PATH];
    WCHAR file_missing[MAX_PATH];
    CHECK(swprintf(file_a, MAX_PATH, L"%ls\\local_a.bin", work_dir) > 0);
    CHECK(swprintf(file_b, MAX_PATH, L"%ls\\local_b.bin", work_dir) > 0);
    CHECK(swprintf(file_empty, MAX_PATH, L"%ls\\local_empty.bin", work_dir) > 0);
    CHECK(swprintf(file_missing, MAX_PATH, L"%ls\\does_not_exist.bin", work_dir) > 0);

    BYTE payload_a[97];
    for (DWORD i = 0u; i < (DWORD)sizeof(payload_a); ++i) {
        payload_a[i] = (BYTE)((i * 37u + 0x13u) & 0xFFu);
    }
    const BYTE payload_b[] = "placeholder415-reentry-backing-B-0123456789";
    const DWORD payload_a_len = (DWORD)sizeof(payload_a);
    const DWORD payload_b_len = (DWORD)(sizeof(payload_b) - 1u);

    CHECK(write_local_file(file_a, payload_a, payload_a_len));
    CHECK(write_local_file(file_b, payload_b, payload_b_len));
    CHECK(write_local_file(file_empty, NULL, 0u));
    DeleteFileW(file_missing);

    // Prepare 0x4000-stride guard pages (committed + PAGE_NOACCESS + PAGE_READONLY).
    BYTE *guard_region = (BYTE *)VirtualAlloc(
        NULL, GUARD_STRIDE * 3u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_region != NULL);
    BYTE *noaccess_page = guard_region + GUARD_STRIDE;
    BYTE *ro_page = guard_region + GUARD_STRIDE * 2u;
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(noaccess_page, GUARD_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro_page, GUARD_STRIDE, PAGE_READONLY, &old_prot));

    GUEST_REMOTE remote;
    GUEST_STATE state;
    GUEST_CHUNK_MAP map;
    GUEST_CALLBACK cb;
    memset(&cb, 0, sizeof(cb));
    cb.vtbl_unk = &k_gcb_unk_vtbl;
    cb.vtbl_cb = &k_gcb_iface_vtbl;
    cb.refs = 1;

    // ------------------------------------------------------------------
    // 1. Happy path: already-complete local placeholder -> real IRandomAccessStream
    //    (exercising all 9 Win64 args including 8-byte stack slot 9 for ppv,
    //     unaligned riid & ppv, exact guest IFileHandle verification, and real
    //     local byte delivery via IInputStream::ReadAsync, Seek, GetInputStreamAt,
    //     CloneStream, read-only enforcement, IClosable::Close, and refcounts).
    // ------------------------------------------------------------------
    {
        init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);

        LOCAL_IFILEHANDLE *retained = NULL;
        state.retain = &retained;
        BYTE unaligned_iid[sizeof(GUID) + 4u];
        BYTE unaligned_ppv[sizeof(void *) + 4u];
        memset(unaligned_iid, 0x3Cu, sizeof(unaligned_iid));
        memset(unaligned_ppv, 0x5Au, sizeof(unaligned_ppv));
        memcpy(unaligned_iid + 1, &k_IID_IRandomAccessStream, sizeof(GUID));
        void *sentinel = (void *)(uintptr_t)0xCAFEBABEULL;
        memcpy(unaligned_ppv + 1, &sentinel, sizeof(void *));

        HRESULT hr = pOrd117(
            file_a,
            0u, /* FileAccessMode_Read */
            0u, /* TransactionType_None */
            &remote.vtbl_unk,
            &state.vtbl_unk,
            NULL,
            0u, /* flags */
            (const GUID *)(unaligned_iid + 1),
            (void **)(unaligned_ppv + 1));
        CHECK(hr == HR_OK);
        CHECK(unaligned_ppv[0] == 0x5Au && unaligned_ppv[1 + sizeof(void *)] == 0x5Au);

        void *ras_raw = NULL;
        memcpy(&ras_raw, unaligned_ppv + 1, sizeof(void *));
        CHECK(ras_raw != NULL);

        // Verify live COM providers were genuinely invoked with exact IFileHandle.
        CHECK(remote.qi_matched >= 1);
        CHECK(remote.read_at_pos_calls == 0);
        CHECK(state.qi_matched >= 1);
        CHECK(state.update_calls == 1);
        CHECK(state.riid_verified == 1);
        CHECK(state.fh_verified == 1);
        CHECK(retained != NULL);
        HANDLE held = INVALID_HANDLE_VALUE;
        CHECK(retained->vtbl->Lock(retained, &held) == HR_OK);
        CHECK(SetFilePointer(held, 0, NULL, FILE_END) == payload_a_len);
        CHECK(retained->vtbl->Unlock(retained) == HR_OK);
        CHECK(state.set_complete_calls == 0);
        CHECK(map.get_size_calls >= 1);
        CHECK(map.get_state_calls >= 1);
        CHECK(map.get_uncached_calls >= 1);
        CHECK(map.last_uncached_query_start == 0u && map.last_uncached_query_len >= (uint64_t)payload_a_len);
        CHECK(map.slot5_calls == 0 && map.slot7_calls == 0);
        CHECK(remote.refs >= 1 && state.refs >= 1 && map.refs >= 1);

        LOCAL_RAS *ras = (LOCAL_RAS *)ras_raw;
        uint64_t size = 0u, pos = 999u;
        uint8_t can_read = 0u, can_write = 1u;
        CHECK(ras->vtbl->get_Size(ras, &size) == HR_OK && size == (uint64_t)payload_a_len);
        CHECK(ras->vtbl->get_Position(ras, &pos) == HR_OK && pos == 0u);
        CHECK(ras->vtbl->get_CanRead(ras, &can_read) == HR_OK && can_read == 1u);
        CHECK(ras->vtbl->get_CanWrite(ras, &can_write) == HR_OK && can_write == 0u);

        // Read-only stream rejects mutation and output views.
        CHECK(FAILED(ras->vtbl->put_Size(ras, 16u)));
        CHECK(ras->vtbl->get_Size(ras, &size) == HR_OK && size == (uint64_t)payload_a_len);
        void *out_s = (void *)(uintptr_t)0x9999ULL;
        CHECK(FAILED(ras->vtbl->GetOutputStreamAt(ras, 0u, &out_s)) && out_s == NULL);

        // Real local byte delivery via IInputStream::ReadAsync + Seek + EOF.
        void *in_raw = NULL;
        CHECK(ras->vtbl->QueryInterface(ras, &k_IID_IInputStream, &in_raw) == HR_OK && in_raw != NULL);
        LOCAL_INPUT_STREAM *in_s = (LOCAL_INPUT_STREAM *)in_raw;

        BYTE buf[128];
        uint32_t got_len = 0u;
        memset(buf, 0xEE, sizeof(buf));
        CHECK(read_input_stream_sync(in_s, buf, 128u, 32u, &got_len) == 0);
        CHECK(got_len == 32u && memcmp(buf, payload_a, 32u) == 0);
        CHECK(ras->vtbl->get_Position(ras, &pos) == HR_OK && pos == 32u);

        CHECK(ras->vtbl->Seek(ras, 50u) == HR_OK);
        CHECK(ras->vtbl->get_Position(ras, &pos) == HR_OK && pos == 50u);
        memset(buf, 0xEE, sizeof(buf));
        CHECK(read_input_stream_sync(in_s, buf, 128u, 20u, &got_len) == 0);
        CHECK(got_len == 20u && memcmp(buf, payload_a + 50u, 20u) == 0);
        CHECK(ras->vtbl->get_Position(ras, &pos) == HR_OK && pos == 70u);

        // Read across EOF delivers exact remaining 17 bytes.
        CHECK(ras->vtbl->Seek(ras, 80u) == HR_OK);
        memset(buf, 0xEE, sizeof(buf));
        CHECK(read_input_stream_sync(in_s, buf, 128u, 40u, &got_len) == 0);
        CHECK(got_len == 17u && memcmp(buf, payload_a + 80u, 17u) == 0);
        CHECK(ras->vtbl->get_Position(ras, &pos) == HR_OK && pos == (uint64_t)payload_a_len);

        // Read at EOF delivers 0 bytes.
        CHECK(read_input_stream_sync(in_s, buf, 128u, 16u, &got_len) == 0);
        CHECK(got_len == 0u);

        // GetInputStreamAt delivers exact offset slice without disturbing main cursor.
        void *at_raw = NULL;
        CHECK(ras->vtbl->GetInputStreamAt(ras, 17u, &at_raw) == HR_OK && at_raw != NULL);
        LOCAL_INPUT_STREAM *at_in = (LOCAL_INPUT_STREAM *)at_raw;
        memset(buf, 0xEE, sizeof(buf));
        CHECK(read_input_stream_sync(at_in, buf, 128u, 24u, &got_len) == 0);
        CHECK(got_len == 24u && memcmp(buf, payload_a + 17u, 24u) == 0);
        CHECK(ras->vtbl->get_Position(ras, &pos) == HR_OK && pos == (uint64_t)payload_a_len);
        CHECK(at_in->vtbl->Release(at_in) == 0u);

        // CloneStream starts at 0, stays read-only, and delivers full exact bytes.
        void *clone_raw = NULL;
        CHECK(ras->vtbl->CloneStream(ras, &clone_raw) == HR_OK && clone_raw != NULL);
        LOCAL_RAS *clone = (LOCAL_RAS *)clone_raw;
        CHECK(clone->vtbl->get_Position(clone, &pos) == HR_OK && pos == 0u);
        CHECK(clone->vtbl->get_Size(clone, &size) == HR_OK && size == (uint64_t)payload_a_len);
        CHECK(clone->vtbl->get_CanRead(clone, &can_read) == HR_OK && can_read == 1u);
        CHECK(clone->vtbl->get_CanWrite(clone, &can_write) == HR_OK && can_write == 0u);
        void *clone_in_raw = NULL;
        CHECK(clone->vtbl->QueryInterface(clone, &k_IID_IInputStream, &clone_in_raw) == HR_OK);
        LOCAL_INPUT_STREAM *clone_in = (LOCAL_INPUT_STREAM *)clone_in_raw;
        memset(buf, 0xEE, sizeof(buf));
        CHECK(read_input_stream_sync(clone_in, buf, 128u, payload_a_len, &got_len) == 0);
        CHECK(got_len == payload_a_len && memcmp(buf, payload_a, payload_a_len) == 0);
        clone_in->vtbl->Release(clone_in);
        CHECK(clone->vtbl->Release(clone) == 0u);

        // IClosable::Close transitions stream to RO_E_CLOSED.
        void *cl_raw = NULL;
        CHECK(ras->vtbl->QueryInterface(ras, &k_IID_IClosable, &cl_raw) == HR_OK && cl_raw != NULL);
        LOCAL_CLOSABLE *closable = (LOCAL_CLOSABLE *)cl_raw;
        CHECK(closable->vtbl->Close(closable) == HR_OK);
        CHECK(ras->vtbl->get_Size(ras, &size) == HR_RO_CLOSED);
        CHECK(ras->vtbl->get_Position(ras, &pos) == HR_RO_CLOSED);
        void *closed_op = (void *)(uintptr_t)0x5555ULL;
        CHECK(in_s->vtbl->ReadAsync(in_s, NULL, 1u, 0u, &closed_op) == HR_RO_CLOSED && closed_op == NULL);

        closable->vtbl->Release(closable);
        in_s->vtbl->Release(in_s);
        CHECK(ras->vtbl->Release(ras) == 0u);
        CHECK(verify_live_file_handle(retained, payload_a, payload_a_len));
        CHECK(retained->vtbl->Release(retained) == 0u);

        // All guest COM provider refcounts returned cleanly to 1; zero remote reads.
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);
        CHECK(remote.read_at_pos_calls == 0);
        CHECK(state.set_complete_calls == 0 && map.slot5_calls == 0 && map.slot7_calls == 0);
    }

    // ------------------------------------------------------------------
    // 2. Alternate valid riids (IInputStream, IUnknown) and 0-byte complete file
    // ------------------------------------------------------------------
    {
        init_guest_bundle(&remote, &state, &map, payload_b, payload_b_len);
        void *in_raw = NULL;
        CHECK(pOrd117(
            file_b, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
            &k_IID_IInputStream, &in_raw) == HR_OK && in_raw != NULL);
        LOCAL_INPUT_STREAM *in_s = (LOCAL_INPUT_STREAM *)in_raw;
        BYTE buf[64];
        uint32_t got_len = 0u;
        CHECK(read_input_stream_sync(in_s, buf, 64u, payload_b_len, &got_len) == 0);
        CHECK(got_len == payload_b_len && memcmp(buf, payload_b, payload_b_len) == 0);
        CHECK(in_s->vtbl->Release(in_s) == 0u);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);
        CHECK(remote.read_at_pos_calls == 0);

        init_guest_bundle(&remote, &state, &map, payload_b, payload_b_len);
        void *unk_raw = NULL;
        CHECK(pOrd117(
            file_b, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
            &k_IID_IUnknown, &unk_raw) == HR_OK && unk_raw != NULL);
        LOCAL_UNK *unk = (LOCAL_UNK *)unk_raw;
        void *ras_from_unk = NULL;
        CHECK(unk->vtbl->QueryInterface(unk, &k_IID_IRandomAccessStream, &ras_from_unk) == HR_OK
            && ras_from_unk != NULL);
        LOCAL_RAS *ras_b = (LOCAL_RAS *)ras_from_unk;
        uint64_t size_b = 0u;
        CHECK(ras_b->vtbl->get_Size(ras_b, &size_b) == HR_OK && size_b == (uint64_t)payload_b_len);
        ras_b->vtbl->Release(ras_b);
        CHECK(unk->vtbl->Release(unk) == 0u);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);
        CHECK(remote.read_at_pos_calls == 0);

        init_guest_bundle(&remote, &state, &map, NULL, 0u);
        void *ras_raw = NULL;
        CHECK(pOrd117(
            file_empty, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
            &k_IID_IRandomAccessStream, &ras_raw) == HR_OK && ras_raw != NULL);
        CHECK(state.update_calls == 1 && state.fh_verified == 1);
        CHECK(map.get_size_calls >= 1 && map.get_state_calls >= 1);
        LOCAL_RAS *ras = (LOCAL_RAS *)ras_raw;
        uint64_t size = 123u;
        CHECK(ras->vtbl->get_Size(ras, &size) == HR_OK && size == 0u);
        void *empty_in_raw = NULL;
        CHECK(ras->vtbl->QueryInterface(ras, &k_IID_IInputStream, &empty_in_raw) == HR_OK);
        LOCAL_INPUT_STREAM *empty_in = (LOCAL_INPUT_STREAM *)empty_in_raw;
        CHECK(read_input_stream_sync(empty_in, buf, 64u, 16u, &got_len) == 0 && got_len == 0u);
        empty_in->vtbl->Release(empty_in);
        CHECK(ras->vtbl->Release(ras) == 0u);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);
        CHECK(remote.read_at_pos_calls == 0);
    }

    // ------------------------------------------------------------------
    // 3. Invalid pointer, guard-page, path, and QI contract rejections
    // ------------------------------------------------------------------
    {
        init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);

        // Bad ppv (NULL, PAGE_NOACCESS, PAGE_READONLY).
        CHECK(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                      &k_IID_IRandomAccessStream, NULL) == HR_POINTER);
        CHECK(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                      &k_IID_IRandomAccessStream, (void **)noaccess_page) == HR_POINTER);
        CHECK(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                      &k_IID_IRandomAccessStream, (void **)ro_page) == HR_POINTER);

        // Bad riid (NULL, straddling PAGE_NOACCESS, unsupported IID).
        void *out = (void *)(uintptr_t)0xDEADULL;
        CHECK(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                      NULL, &out) == HR_POINTER && out == NULL);
        out = (void *)(uintptr_t)0xDEADULL;
        const GUID *straddle_iid = (const GUID *)(noaccess_page - 8);
        CHECK(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                      straddle_iid, &out) == HR_POINTER && out == NULL);
        out = (void *)(uintptr_t)0xDEADULL;
        CHECK(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                      &k_IID_Unsupported, &out) == HR_NOINTERFACE && out == NULL);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);

        // Invalid / missing / relative / directory paths.
        out = (void *)(uintptr_t)0xDEADULL;
        CHECK(FAILED(pOrd117(NULL, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == NULL);
        out = (void *)(uintptr_t)0xDEADULL;
        CHECK(FAILED(pOrd117(L"", 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == NULL);
        out = (void *)(uintptr_t)0xDEADULL;
        CHECK(FAILED(pOrd117(L"relative\\placeholder.bin", 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk,
                             NULL, 0u, &k_IID_IRandomAccessStream, &out)) && out == NULL);
        out = (void *)(uintptr_t)0xDEADULL;
        CHECK(FAILED(pOrd117(file_missing, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == NULL);
        out = (void *)(uintptr_t)0xDEADULL;
        CHECK(FAILED(pOrd117(work_dir, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == NULL);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);

        // Retail initializes ppv only after the provider QIs have succeeded.
        out = (void *)(uintptr_t)0xDEADULL;
        CHECK(FAILED(pOrd117(file_a, 0u, 0u, NULL, &state.vtbl_unk, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == (void *)(uintptr_t)0xDEADULL);
        out = (void *)(uintptr_t)0xDEADULL;
        CHECK(FAILED(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, NULL, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == (void *)(uintptr_t)0xDEADULL);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);

        init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);
        remote.support_iface = 0;
        out = (void *)(uintptr_t)0xDEADULL;
        CHECK(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                      &k_IID_IRandomAccessStream, &out) == HR_NOINTERFACE && out == (void *)(uintptr_t)0xDEADULL);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);

        init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);
        state.support_iface = 0;
        out = (void *)(uintptr_t)0xDEADULL;
        CHECK(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                      &k_IID_IRandomAccessStream, &out) == HR_NOINTERFACE && out == (void *)(uintptr_t)0xDEADULL);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);
    }

    // ------------------------------------------------------------------
    // 4. Bounded subset rejections: access != 0, transaction != 0,
    //    callback != NULL, flags != 0
    // ------------------------------------------------------------------
    {
        const struct {
            UINT32 access;
            UINT32 transaction;
            int use_cb;
            UINT32 flags;
        } cases[] = {
            { 1u, 0u, 0, 0u },          /* FileAccessMode_ReadWrite */
            { 2u, 0u, 0, 0u },          /* invalid FileAccessMode */
            { 0u, 1u, 0, 0u },          /* transacted */
            { 0u, 2u, 0, 0u },          /* unsupported transaction enum */
            { 0u, 0u, 1, 0u },          /* non-NULL IFilePlaceholderCallback */
            { 0u, 0u, 0, 1u },          /* non-zero flags bit 0 */
            { 0u, 0u, 0, 2u },          /* non-zero flags bit 1 */
            { 0u, 0u, 0, 0x80000000u }, /* high flags bit */
        };

        for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); ++i) {
            init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);
            cb.cb_calls = 0;
            void *out = (void *)(uintptr_t)0xBEEFULL;
            HRESULT hr = pOrd117(
                file_a,
                cases[i].access,
                cases[i].transaction,
                &remote.vtbl_unk,
                &state.vtbl_unk,
                cases[i].use_cb ? (void *)&cb.vtbl_unk : NULL,
                cases[i].flags,
                &k_IID_IRandomAccessStream,
                &out);
            CHECK(FAILED(hr) && out == (void *)(uintptr_t)0xBEEFULL);
            CHECK(state.update_calls == 0);
            CHECK(remote.read_at_pos_calls == 0);
            CHECK(cb.cb_calls == 0);
            CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1 && cb.refs == 1);
        }
    }

    // ------------------------------------------------------------------
    // 5. Rejected unhydrated, lying, size-mismatched, and failing COM claims
    // ------------------------------------------------------------------
    {
        void *out = NULL;

        // 5a. Completion state == 0 (Unknown), 1 (Incomplete), 3 (Invalid).
        const uint32_t bad_states[3] = { FILE_COMPLETION_UNKNOWN, FILE_COMPLETION_INCOMPLETE, 3u };
        for (size_t i = 0; i < 3; ++i) {
            init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);
            map.completion_state = bad_states[i];
            out = (void *)(uintptr_t)0xFEEDULL;
            CHECK(FAILED(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                                 &k_IID_IRandomAccessStream, &out)) && out == NULL);
            CHECK(state.update_calls == 1 && state.fh_verified == 1);
            CHECK(remote.read_at_pos_calls == 0);
            CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);
        }

        // 5b. Completion state claims 2 (Complete) but GetFirstUncachedChunk reports uncached bytes.
        init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);
        map.uncached_start = 0u;
        map.uncached_len = 16u;
        out = (void *)(uintptr_t)0xFEEDULL;
        CHECK(FAILED(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == NULL);
        CHECK(remote.read_at_pos_calls == 0);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);

        init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);
        map.uncached_start = payload_a_len - 1u;
        map.uncached_len = 1u;
        out = (void *)(uintptr_t)0xFEEDULL;
        CHECK(FAILED(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == NULL);
        CHECK(remote.read_at_pos_calls == 0);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);

        // 5c. IFileChunkMap::GetFileSize disagrees with actual bounded local file length.
        const uint64_t bad_sizes[4] = {
            0u,
            (uint64_t)payload_a_len - 1u,
            (uint64_t)payload_a_len + 1u,
            0x100000000ULL
        };
        for (size_t i = 0; i < 4; ++i) {
            init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);
            map.reported_size = bad_sizes[i];
            out = (void *)(uintptr_t)0xFEEDULL;
            CHECK(FAILED(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                                 &k_IID_IRandomAccessStream, &out)) && out == NULL);
            CHECK(remote.read_at_pos_calls == 0);
            CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);
        }

        // Empty local file with non-zero reported placeholder length must also fail.
        init_guest_bundle(&remote, &state, &map, NULL, 0u);
        map.reported_size = 1u;
        out = (void *)(uintptr_t)0xFEEDULL;
        CHECK(FAILED(pOrd117(file_empty, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == NULL);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);

        // 5d. Guest COM method failures and broken null-map return.
        init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);
        state.update_hr = HR_CLOUD_FAIL;
        out = (void *)(uintptr_t)0xFEEDULL;
        CHECK(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                      &k_IID_IRandomAccessStream, &out) == HR_CLOUD_FAIL && out == NULL);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);

        init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);
        state.return_null_map = 1;
        out = (void *)(uintptr_t)0xFEEDULL;
        CHECK(FAILED(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == NULL);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);

        init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);
        map.support_iface = 0;
        out = (void *)(uintptr_t)0xFEEDULL;
        CHECK(FAILED(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == NULL);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);

        init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);
        map.size_hr = HR_CLOUD_FAIL;
        out = (void *)(uintptr_t)0xFEEDULL;
        CHECK(FAILED(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == NULL);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);

        init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);
        map.state_hr = HR_CLOUD_FAIL;
        out = (void *)(uintptr_t)0xFEEDULL;
        CHECK(FAILED(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == NULL);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);

        init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);
        map.uncached_hr = HR_CLOUD_FAIL;
        out = (void *)(uintptr_t)0xFEEDULL;
        CHECK(FAILED(pOrd117(file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
                             &k_IID_IRandomAccessStream, &out)) && out == NULL);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);
    }

    // ------------------------------------------------------------------
    // 6. Same-thread reentry during guest COM callbacks:
    //    - Reenter #117 on file_b inside UpdatePlaceholderInformationAndGetChunkMap
    //    - Reenter #117 on file_a (same file, read-only) inside GetFileCompletionState
    //    - Reenter #117 on file_b inside GetFirstUncachedChunk
    // ------------------------------------------------------------------
    {
        init_guest_bundle(&remote, &state, &map, payload_a, payload_a_len);

        REENTER_CTX ctx_b = { pOrd117, file_b, payload_b, payload_b_len, 1 };
        REENTER_CTX ctx_a = { pOrd117, file_a, payload_a, payload_a_len, 0 };
        REENTER_CTX ctx_b2 = { pOrd117, file_b, payload_b, payload_b_len, 0 };

        state.reenter_in_update = reenter_open_and_read;
        state.reenter_update_ctx = &ctx_b;
        state.reenter_update_rc = -1;

        map.reenter_in_state = reenter_open_and_read;
        map.reenter_state_ctx = &ctx_a;
        map.reenter_state_rc = -1;

        map.reenter_in_uncached = reenter_open_and_read;
        map.reenter_uncached_ctx = &ctx_b2;
        map.reenter_uncached_rc = -1;

        void *ras_raw = NULL;
        CHECK(pOrd117(
            file_a, 0u, 0u, &remote.vtbl_unk, &state.vtbl_unk, NULL, 0u,
            &k_IID_IRandomAccessStream, &ras_raw) == HR_OK && ras_raw != NULL);
        CHECK(state.reenter_in_update == NULL && state.reenter_update_rc == 0);
        CHECK(map.reenter_in_state == NULL && map.reenter_state_rc == 0);
        CHECK(map.reenter_in_uncached == NULL && map.reenter_uncached_rc == 0);

        LOCAL_RAS *ras = (LOCAL_RAS *)ras_raw;
        void *in_raw = NULL;
        CHECK(ras->vtbl->QueryInterface(ras, &k_IID_IInputStream, &in_raw) == HR_OK && in_raw != NULL);
        LOCAL_INPUT_STREAM *in_s = (LOCAL_INPUT_STREAM *)in_raw;

        BYTE buf[128];
        uint32_t got_len = 0u;
        CHECK(read_input_stream_sync(in_s, buf, 128u, payload_a_len, &got_len) == 0);
        CHECK(got_len == payload_a_len && memcmp(buf, payload_a, payload_a_len) == 0);

        in_s->vtbl->Release(in_s);
        CHECK(ras->vtbl->Release(ras) == 0u);
        CHECK(remote.refs == 1 && state.refs == 1 && map.refs == 1);
        CHECK(remote.read_at_pos_calls == 0);
    }

    // Verify local backing files were never modified and clean up all temp artifacts.
    CHECK(verify_local_file_unchanged(file_a, payload_a, payload_a_len));
    CHECK(verify_local_file_unchanged(file_b, payload_b, payload_b_len));
    CHECK(verify_local_file_unchanged(file_empty, NULL, 0u));

    CHECK(DeleteFileW(file_a));
    CHECK(DeleteFileW(file_b));
    CHECK(DeleteFileW(file_empty));
    CHECK(RemoveDirectoryW(work_dir));
    CHECK(VirtualFree(guard_region, 0u, MEM_RELEASE));

    puts("PASS zero_placeholder415");
    return 0;
}
