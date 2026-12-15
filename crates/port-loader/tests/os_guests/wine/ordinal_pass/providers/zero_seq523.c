// Dynamic Win64 guest test for mf.dll!MFCreateSequencerSourceRemoteStream
// (forwarded to mfcore.dll!MFCreateSequencerSourceRemoteStream ->
// CSeqSourceRemoteStream::CreateInstance, verified against mfcore.dll 22621.382).
// Uses caller-supplied in-process local COM fixtures in MTA with MFStartup;
// bounded synchronous delivery with no hangs.
#undef _WIN32_WINNT
#include "check.h"

#define MF_VER 0x00020070u
#define MF_STARTUP_FULL_FLAGS 0u
#define MF_EVENT_NO_WAIT 1u
#define COINIT_MTA 0u
#define VT_UI4_VAL 19u

#define ME_STREAM_STARTED 202u
#define ME_STREAM_SEEKED 204u
#define ME_STREAM_STOPPED 208u
#define ME_STREAM_PAUSED 210u
#define ME_END_OF_STREAM 212u
#define ME_MEDIA_SAMPLE 213u
#define ME_STREAM_FORMAT_CHANGED 216u

#define SEQ_TRANSLATE_ORIGINAL 1u
#define SEQ_TRANSLATE_DROP 2u
#define SEQ_TRANSLATE_TRANSLATED 3u

#define MF_E_SHUTDOWN_HR ((HRESULT)0xC00D3E85u)
#define MF_E_END_OF_STREAM_HR ((HRESULT)0xC00D3E84u)
#define MF_E_NO_EVENTS_AVAILABLE_HR ((HRESULT)0xC00D3E80u)

typedef HRESULT(WINAPI *PfnCoInitializeEx)(void *, DWORD);
typedef void(WINAPI *PfnCoUninitialize)(void);
typedef HRESULT(WINAPI *PfnMFStartup)(ULONG, DWORD);
typedef HRESULT(WINAPI *PfnMFShutdown)(void);
typedef HRESULT(WINAPI *PfnMFCreateMediaEvent)(DWORD, const GUID *, HRESULT, const void *, void **);
typedef HRESULT(WINAPI *PfnMFCreateAsyncResult)(void *, void *, void *, void **);
typedef HRESULT(WINAPI *PfnMFCreateSequencerSourceRemoteStream)(void *, void *, void **);

typedef struct {
    WORD vt;
    WORD r1, r2, r3;
    UINT64 val;
    UINT64 extra;
} PropVarMini;

// COM IIDs verified against retail mfcore.dll 10.0.22621.382 .rdata.
static const GUID IID_UNKNOWN_G = {
    0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID IID_MEDIA_EVENT_GEN_G = {
    0x2cd0bd52, 0xbcd5, 0x4b89, {0xb6, 0x2c, 0xea, 0xdc, 0x0c, 0x03, 0x1e, 0x7d}};
static const GUID IID_MEDIA_STREAM_G = {
    0xd182108f, 0x4ec6, 0x443f, {0xaa, 0x42, 0xa7, 0x11, 0x06, 0xec, 0x82, 0x5f}};
static const GUID IID_SHUTDOWN_G = {
    0x97ec2ea4, 0x0e42, 0x4937, {0x97, 0xac, 0x9d, 0x6d, 0x32, 0x88, 0x24, 0xe1}};
static const GUID IID_ASYNC_CALLBACK_G = {
    0xa27003cf, 0x2354, 0x4f2a, {0x8d, 0x6a, 0xab, 0x7c, 0xff, 0x15, 0x43, 0x7e}};
static const GUID IID_SEQ_REMOTE_CB_G = {
    0x994e23ae, 0x19cb, 0x4de1, {0xa6, 0x4c, 0xac, 0xf2, 0xed, 0xcb, 0xe5, 0x9e}};

static const GUID GUID_ZERO_G = {0, 0, 0, {0, 0, 0, 0, 0, 0, 0, 0}};
static const GUID GUID_EXT_ORIG_G = {
    0x11223344, 0x5566, 0x7788, {0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01}};
static const GUID GUID_EXT_TRANS_G = {
    0x22334455, 0x6677, 0x8899, {0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x02}};
static const GUID IID_BOGUS_G = {
    0xdeadbeef, 0x1234, 0x5678, {0x9a, 0xbc, 0xde, 0xf0, 0x12, 0x34, 0x56, 0x78}};

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static void *vslot(void *obj, size_t idx) {
    return (*(void ***)obj)[idx];
}

static HRESULT com_qi(void *obj, const GUID *iid, void **out) {
    typedef HRESULT(WINAPI *Fn)(void *, const GUID *, void **);
    return ((Fn)vslot(obj, 0))(obj, iid, out);
}

static ULONG com_addref(void *obj) {
    typedef ULONG(WINAPI *Fn)(void *);
    return ((Fn)vslot(obj, 1))(obj);
}

static ULONG com_release(void *obj) {
    typedef ULONG(WINAPI *Fn)(void *);
    return ((Fn)vslot(obj, 2))(obj);
}

static HRESULT meg_get_event(void *obj, DWORD flags, void **out) {
    typedef HRESULT(WINAPI *Fn)(void *, DWORD, void **);
    return ((Fn)vslot(obj, 3))(obj, flags, out);
}

static HRESULT meg_begin_get_event(void *obj, void *cb, void *state) {
    typedef HRESULT(WINAPI *Fn)(void *, void *, void *);
    return ((Fn)vslot(obj, 4))(obj, cb, state);
}

static HRESULT meg_end_get_event(void *obj, void *ar, void **out) {
    typedef HRESULT(WINAPI *Fn)(void *, void *, void **);
    return ((Fn)vslot(obj, 5))(obj, ar, out);
}

static HRESULT meg_queue_event(void *obj, DWORD met, const GUID *ext, HRESULT hr, const void *pv) {
    typedef HRESULT(WINAPI *Fn)(void *, DWORD, const GUID *, HRESULT, const void *);
    return ((Fn)vslot(obj, 6))(obj, met, ext, hr, pv);
}

static HRESULT stream_get_media_source(void *obj, void **out) {
    typedef HRESULT(WINAPI *Fn)(void *, void **);
    return ((Fn)vslot(obj, 7))(obj, out);
}

static HRESULT stream_get_stream_desc(void *obj, void **out) {
    typedef HRESULT(WINAPI *Fn)(void *, void **);
    return ((Fn)vslot(obj, 8))(obj, out);
}

static HRESULT stream_request_sample(void *obj, void *token) {
    typedef HRESULT(WINAPI *Fn)(void *, void *);
    return ((Fn)vslot(obj, 9))(obj, token);
}

static HRESULT shutdown_call(void *obj) {
    typedef HRESULT(WINAPI *Fn)(void *);
    return ((Fn)vslot(obj, 3))(obj);
}

static HRESULT shutdown_get_status(void *obj, DWORD *status) {
    typedef HRESULT(WINAPI *Fn)(void *, DWORD *);
    return ((Fn)vslot(obj, 4))(obj, status);
}

static HRESULT async_cb_invoke(void *obj, void *ar) {
    typedef HRESULT(WINAPI *Fn)(void *, void *);
    return ((Fn)vslot(obj, 4))(obj, ar);
}

static HRESULT async_res_get_state(void *obj, void **out) {
    typedef HRESULT(WINAPI *Fn)(void *, void **);
    return ((Fn)vslot(obj, 3))(obj, out);
}

static HRESULT ev_get_type(void *ev, DWORD *met) {
    typedef HRESULT(WINAPI *Fn)(void *, DWORD *);
    return ((Fn)vslot(ev, 33))(ev, met);
}

static HRESULT ev_get_ext_type(void *ev, GUID *ext) {
    typedef HRESULT(WINAPI *Fn)(void *, GUID *);
    return ((Fn)vslot(ev, 34))(ev, ext);
}

static HRESULT ev_get_status(void *ev, HRESULT *hr) {
    typedef HRESULT(WINAPI *Fn)(void *, HRESULT *);
    return ((Fn)vslot(ev, 35))(ev, hr);
}

static HRESULT ev_get_value(void *ev, PropVarMini *pv) {
    typedef HRESULT(WINAPI *Fn)(void *, void *);
    return ((Fn)vslot(ev, 36))(ev, pv);
}

static HRESULT make_ui4_event(PfnMFCreateMediaEvent create_ev, DWORD met, const GUID *ext,
                              HRESULT hr_status, UINT32 tag, void **out) {
    PropVarMini pv;
    memset(&pv, 0, sizeof(pv));
    pv.vt = (WORD)VT_UI4_VAL;
    pv.val = (UINT64)tag;
    return create_ev(met, ext, hr_status, &pv, out);
}

static int check_ui4_event(void *ev, DWORD want_met, const GUID *want_ext, HRESULT want_status,
                           UINT32 want_tag) {
    DWORD met = 0;
    GUID ext;
    HRESULT st = E_FAIL;
    PropVarMini pv;
    memset(&ext, 0xaa, sizeof(ext));
    memset(&pv, 0, sizeof(pv));
    if (ev_get_type(ev, &met) != S_OK || met != want_met)
        return 0;
    if (ev_get_ext_type(ev, &ext) != S_OK || !guid_eq(&ext, want_ext))
        return 0;
    if (ev_get_status(ev, &st) != S_OK || st != want_status)
        return 0;
    if (ev_get_value(ev, &pv) != S_OK || (DWORD)pv.vt != VT_UI4_VAL || (UINT32)pv.val != want_tag)
        return 0;
    return 1;
}

// --- Fixture 1: Local IUnknown token for RequestSample / BeginGetEvent state ---
typedef struct {
    HRESULT(WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG(WINAPI *AddRef)(void *);
    ULONG(WINAPI *Release)(void *);
} UnknownVtbl;

typedef struct {
    const UnknownVtbl *lpVtbl;
    volatile LONG ref;
} LocalToken;

static HRESULT WINAPI tok_qi(void *iface, const GUID *iid, void **out) {
    LocalToken *self = (LocalToken *)iface;
    if (!out)
        return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &IID_UNKNOWN_G)) {
        InterlockedIncrement(&self->ref);
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI tok_addref(void *iface) {
    return (ULONG)InterlockedIncrement(&((LocalToken *)iface)->ref);
}

static ULONG WINAPI tok_release(void *iface) {
    return (ULONG)InterlockedDecrement(&((LocalToken *)iface)->ref);
}

static const UnknownVtbl k_token_vtbl = {tok_qi, tok_addref, tok_release};

// --- Fixture 2: Local IMFMediaStream (in-process source stream) ---
typedef struct {
    HRESULT(WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG(WINAPI *AddRef)(void *);
    ULONG(WINAPI *Release)(void *);
    HRESULT(WINAPI *GetEvent)(void *, DWORD, void **);
    HRESULT(WINAPI *BeginGetEvent)(void *, void *, void *);
    HRESULT(WINAPI *EndGetEvent)(void *, void *, void **);
    HRESULT(WINAPI *QueueEvent)(void *, DWORD, const GUID *, HRESULT, const void *);
    HRESULT(WINAPI *GetMediaSource)(void *, void **);
    HRESULT(WINAPI *GetStreamDescriptor)(void *, void **);
    HRESULT(WINAPI *RequestSample)(void *, void *);
} MediaStreamVtbl;

typedef struct {
    const MediaStreamVtbl *lpVtbl;
    volatile LONG ref;
    LONG begin_count;
    LONG end_count;
    LONG request_sample_count;
    void *pending_cb;
    void *pending_state;
    void *deliver_event;
    void *last_result;
    void *last_token;
    HRESULT begin_hr;
    HRESULT end_hr;
    HRESULT request_sample_hr;
} LocalStream;

static HRESULT WINAPI ls_qi(void *iface, const GUID *iid, void **out) {
    LocalStream *self = (LocalStream *)iface;
    if (!out)
        return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &IID_UNKNOWN_G) || guid_eq(iid, &IID_MEDIA_EVENT_GEN_G) ||
        guid_eq(iid, &IID_MEDIA_STREAM_G)) {
        InterlockedIncrement(&self->ref);
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI ls_addref(void *iface) {
    return (ULONG)InterlockedIncrement(&((LocalStream *)iface)->ref);
}

static ULONG WINAPI ls_release(void *iface) {
    return (ULONG)InterlockedDecrement(&((LocalStream *)iface)->ref);
}

static HRESULT WINAPI ls_get_event(void *iface, DWORD flags, void **out) {
    (void)iface;
    (void)flags;
    if (out)
        *out = NULL;
    return E_NOTIMPL;
}

static HRESULT WINAPI ls_begin_get_event(void *iface, void *cb, void *state) {
    LocalStream *self = (LocalStream *)iface;
    if (!cb)
        return E_INVALIDARG;
    self->begin_count++;
    if (self->begin_hr < 0)
        return self->begin_hr;
    if (self->pending_cb) {
        com_release(self->pending_cb);
        self->pending_cb = NULL;
    }
    if (self->pending_state) {
        com_release(self->pending_state);
        self->pending_state = NULL;
    }
    com_addref(cb);
    self->pending_cb = cb;
    if (state) {
        com_addref(state);
        self->pending_state = state;
    }
    return S_OK;
}

static HRESULT WINAPI ls_end_get_event(void *iface, void *ar, void **out) {
    LocalStream *self = (LocalStream *)iface;
    if (!ar || !out)
        return E_INVALIDARG;
    *out = NULL;
    self->end_count++;
    self->last_result = ar;
    if (self->end_hr < 0)
        return self->end_hr;
    if (!self->deliver_event)
        return E_UNEXPECTED;
    com_addref(self->deliver_event);
    *out = self->deliver_event;
    return S_OK;
}

static HRESULT WINAPI ls_queue_event(void *iface, DWORD met, const GUID *ext, HRESULT hr,
                                     const void *pv) {
    (void)iface;
    (void)met;
    (void)ext;
    (void)hr;
    (void)pv;
    return E_NOTIMPL;
}

static HRESULT WINAPI ls_get_media_source(void *iface, void **out) {
    (void)iface;
    if (out)
        *out = NULL;
    return E_NOTIMPL;
}

static HRESULT WINAPI ls_get_stream_desc(void *iface, void **out) {
    (void)iface;
    if (out)
        *out = NULL;
    return E_NOTIMPL;
}

static HRESULT WINAPI ls_request_sample(void *iface, void *token) {
    LocalStream *self = (LocalStream *)iface;
    self->request_sample_count++;
    self->last_token = token;
    return self->request_sample_hr;
}

static const MediaStreamVtbl k_stream_vtbl = {
    ls_qi,
    ls_addref,
    ls_release,
    ls_get_event,
    ls_begin_get_event,
    ls_end_get_event,
    ls_queue_event,
    ls_get_media_source,
    ls_get_stream_desc,
    ls_request_sample,
};

static void stream_init(LocalStream *s) {
    memset(s, 0, sizeof(*s));
    s->lpVtbl = &k_stream_vtbl;
    s->ref = 1;
    s->begin_hr = S_OK;
    s->end_hr = S_OK;
    s->request_sample_hr = S_OK;
}

static void stream_cancel_pending(LocalStream *s) {
    if (s->pending_cb) {
        com_release(s->pending_cb);
        s->pending_cb = NULL;
    }
    if (s->pending_state) {
        com_release(s->pending_state);
        s->pending_state = NULL;
    }
}

static int stream_deliver(LocalStream *s, void *ev, PfnMFCreateAsyncResult create_ar) {
    void *cb = s->pending_cb;
    void *state = s->pending_state;
    void *ar = NULL;
    HRESULT hr;
    if (!cb)
        return 0;
    s->pending_cb = NULL;
    s->pending_state = NULL;
    if (create_ar(ev, cb, state, &ar) != S_OK || !ar) {
        com_release(cb);
        if (state)
            com_release(state);
        return 0;
    }
    s->deliver_event = ev;
    hr = async_cb_invoke(cb, ar);
    s->deliver_event = NULL;
    com_release(ar);
    com_release(cb);
    if (state)
        com_release(state);
    return hr == S_OK;
}

// --- Fixture 3: Local IMFSequencerRemoteStreamCallback (slot 3 TranslateEvent) ---
typedef struct {
    HRESULT(WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG(WINAPI *AddRef)(void *);
    ULONG(WINAPI *Release)(void *);
    HRESULT(WINAPI *TranslateEvent)(void *, void *, DWORD *, void **);
} SeqRemoteCbVtbl;

typedef struct {
    const SeqRemoteCbVtbl *lpVtbl;
    volatile LONG ref;
    LONG translate_count;
    DWORD last_in_type;
    void *last_in_event;
    DWORD next_status;
    void *next_out_event;
    HRESULT next_hr;
} LocalCallback;

static HRESULT WINAPI lcb_qi(void *iface, const GUID *iid, void **out) {
    LocalCallback *self = (LocalCallback *)iface;
    if (!out)
        return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &IID_UNKNOWN_G) || guid_eq(iid, &IID_SEQ_REMOTE_CB_G)) {
        InterlockedIncrement(&self->ref);
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI lcb_addref(void *iface) {
    return (ULONG)InterlockedIncrement(&((LocalCallback *)iface)->ref);
}

static ULONG WINAPI lcb_release(void *iface) {
    return (ULONG)InterlockedDecrement(&((LocalCallback *)iface)->ref);
}

static HRESULT WINAPI lcb_translate_event(void *iface, void *ev, DWORD *status, void **out_ev) {
    LocalCallback *self = (LocalCallback *)iface;
    DWORD met = 0;
    if (!ev || !status || !out_ev)
        return E_INVALIDARG;
    *out_ev = NULL;
    self->translate_count++;
    self->last_in_event = ev;
    if (ev_get_type(ev, &met) == S_OK)
        self->last_in_type = met;
    else
        self->last_in_type = 0;
    *status = self->next_status;
    if (self->next_hr >= 0 && self->next_status == SEQ_TRANSLATE_TRANSLATED &&
        self->next_out_event) {
        com_addref(self->next_out_event);
        *out_ev = self->next_out_event;
    }
    return self->next_hr;
}

static const SeqRemoteCbVtbl k_callback_vtbl = {
    lcb_qi,
    lcb_addref,
    lcb_release,
    lcb_translate_event,
};

static void callback_init(LocalCallback *cb) {
    memset(cb, 0, sizeof(*cb));
    cb->lpVtbl = &k_callback_vtbl;
    cb->ref = 1;
    cb->next_status = SEQ_TRANSLATE_ORIGINAL;
    cb->next_hr = S_OK;
}

// --- Fixture 4: Local IMFAsyncCallback for bounded remote->BeginGetEvent ---
typedef struct {
    HRESULT(WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG(WINAPI *AddRef)(void *);
    ULONG(WINAPI *Release)(void *);
    HRESULT(WINAPI *GetParameters)(void *, DWORD *, DWORD *);
    HRESULT(WINAPI *Invoke)(void *, void *);
} AsyncCbVtbl;

typedef struct {
    const AsyncCbVtbl *lpVtbl;
    volatile LONG ref;
    volatile LONG invoke_count;
    HANDLE done;
    void *result;
} LocalAsyncCb;

static HRESULT WINAPI acb_qi(void *iface, const GUID *iid, void **out) {
    LocalAsyncCb *self = (LocalAsyncCb *)iface;
    if (!out)
        return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &IID_UNKNOWN_G) || guid_eq(iid, &IID_ASYNC_CALLBACK_G)) {
        InterlockedIncrement(&self->ref);
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI acb_addref(void *iface) {
    return (ULONG)InterlockedIncrement(&((LocalAsyncCb *)iface)->ref);
}

static ULONG WINAPI acb_release(void *iface) {
    return (ULONG)InterlockedDecrement(&((LocalAsyncCb *)iface)->ref);
}

static HRESULT WINAPI acb_get_params(void *iface, DWORD *flags, DWORD *queue) {
    (void)iface;
    if (!flags || !queue)
        return E_POINTER;
    *flags = 0;
    *queue = 2; // MFASYNC_CALLBACK_QUEUE_MULTITHREADED
    return S_OK;
}

static HRESULT WINAPI acb_invoke(void *iface, void *ar) {
    LocalAsyncCb *self = (LocalAsyncCb *)iface;
    if (ar)
        com_addref(ar);
    self->result = ar;
    InterlockedIncrement(&self->invoke_count);
    SetEvent(self->done);
    return S_OK;
}

static const AsyncCbVtbl k_async_cb_vtbl = {
    acb_qi,
    acb_addref,
    acb_release,
    acb_get_params,
    acb_invoke,
};

int main(void) {
    CHECK(sizeof(PropVarMini) == 24);

    HMODULE ole32 = LoadLibraryA("ole32.dll");
    HMODULE mfplat = LoadLibraryA("mfplat.dll");
    HMODULE mf = LoadLibraryA("mf.dll");
    CHECK(ole32 && mfplat && mf);

    PfnCoInitializeEx co_init = (PfnCoInitializeEx)(void *)GetProcAddress(ole32, "CoInitializeEx");
    PfnCoUninitialize co_uninit =
        (PfnCoUninitialize)(void *)GetProcAddress(ole32, "CoUninitialize");
    PfnMFStartup mf_startup = (PfnMFStartup)(void *)GetProcAddress(mfplat, "MFStartup");
    PfnMFShutdown mf_shutdown = (PfnMFShutdown)(void *)GetProcAddress(mfplat, "MFShutdown");
    PfnMFCreateMediaEvent create_ev =
        (PfnMFCreateMediaEvent)(void *)GetProcAddress(mfplat, "MFCreateMediaEvent");
    PfnMFCreateAsyncResult create_ar =
        (PfnMFCreateAsyncResult)(void *)GetProcAddress(mfplat, "MFCreateAsyncResult");
    PfnMFCreateSequencerSourceRemoteStream create_remote =
        (PfnMFCreateSequencerSourceRemoteStream)(void *)GetProcAddress(
            mf, "MFCreateSequencerSourceRemoteStream");
    CHECK(co_init && co_uninit && mf_startup && mf_shutdown && create_ev && create_ar &&
          create_remote);

    HRESULT co_hr = co_init(NULL, COINIT_MTA);
    CHECK(co_hr == S_OK || co_hr == S_FALSE);
    CHECK(mf_startup(MF_VER, MF_STARTUP_FULL_FLAGS) == S_OK);

    LocalToken token = {&k_token_vtbl, 1};
    LocalStream stream;
    LocalCallback cb;
    stream_init(&stream);
    callback_init(&cb);

    LocalAsyncCb out_cb;
    memset(&out_cb, 0, sizeof(out_cb));
    out_cb.lpVtbl = &k_async_cb_vtbl;
    out_cb.ref = 1;
    out_cb.done = CreateEventA(NULL, TRUE, FALSE, NULL);
    CHECK(out_cb.done != NULL);

    // 1. Null out-parameter rejection and successful creation + constructor priming.
    CHECK(create_remote(&stream, &cb, NULL) == E_INVALIDARG);
    void *remote = NULL;
    CHECK(create_remote(&stream, &cb, &remote) == S_OK && remote != NULL);
    CHECK(stream.ref >= 2 && cb.ref >= 2);
    CHECK(stream.begin_count == 1 && stream.pending_cb != NULL && stream.pending_state == NULL);

    // 2. QueryInterface and non-implemented IMFMediaStream metadata accessors.
    void *qi_unk = NULL, *qi_meg = NULL, *qi_ms = NULL, *shutdown = NULL;
    void *qi_bad = (void *)(uintptr_t)0x1234;
    CHECK(com_qi(remote, &IID_UNKNOWN_G, &qi_unk) == S_OK && qi_unk == remote);
    CHECK(com_qi(remote, &IID_MEDIA_EVENT_GEN_G, &qi_meg) == S_OK && qi_meg == remote);
    CHECK(com_qi(remote, &IID_MEDIA_STREAM_G, &qi_ms) == S_OK && qi_ms == remote);
    CHECK(com_qi(remote, &IID_SHUTDOWN_G, &shutdown) == S_OK && shutdown != NULL);
    CHECK(com_qi(remote, &IID_BOGUS_G, &qi_bad) == E_NOINTERFACE && qi_bad == NULL);
    HRESULT qi_null_hr = com_qi(remote, &IID_UNKNOWN_G, NULL);
    CHECK(qi_null_hr == E_INVALIDARG || qi_null_hr == E_POINTER);
    com_release(qi_ms);
    com_release(qi_meg);
    com_release(qi_unk);

    void *tmp_ptr = (void *)(uintptr_t)1;
    CHECK(stream_get_media_source(remote, &tmp_ptr) == E_NOTIMPL);
    CHECK(stream_get_stream_desc(remote, &tmp_ptr) == E_NOTIMPL);

    void *got = NULL;
    CHECK(meg_get_event(remote, MF_EVENT_NO_WAIT, &got) == MF_E_NO_EVENTS_AVAILABLE_HR &&
          got == NULL);

    // 3. Status 1: deliver original event unchanged.
    void *ev_orig = NULL;
    CHECK(make_ui4_event(create_ev, ME_STREAM_STARTED, &GUID_EXT_ORIG_G, S_OK, 0x101u, &ev_orig) ==
          S_OK);
    cb.next_status = SEQ_TRANSLATE_ORIGINAL;
    cb.next_out_event = NULL;
    cb.next_hr = S_OK;
    CHECK(stream_deliver(&stream, ev_orig, create_ar));
    CHECK(stream.end_count == 1 && cb.translate_count == 1);
    CHECK(cb.last_in_type == ME_STREAM_STARTED && cb.last_in_event == ev_orig);
    CHECK(stream.begin_count == 2 && stream.pending_cb != NULL);
    CHECK(meg_get_event(remote, MF_EVENT_NO_WAIT, &got) == S_OK && got == ev_orig);
    CHECK(check_ui4_event(got, ME_STREAM_STARTED, &GUID_EXT_ORIG_G, S_OK, 0x101u));
    com_release(got);
    got = NULL;
    CHECK(meg_get_event(remote, MF_EVENT_NO_WAIT, &got) == MF_E_NO_EVENTS_AVAILABLE_HR);

    // 4. Status 3: deliver translated replacement event instead of original.
    void *ev_in = NULL, *ev_trans = NULL;
    CHECK(make_ui4_event(create_ev, ME_STREAM_SEEKED, &GUID_EXT_ORIG_G, S_OK, 0x201u, &ev_in) ==
          S_OK);
    CHECK(make_ui4_event(create_ev, ME_STREAM_FORMAT_CHANGED, &GUID_EXT_TRANS_G, S_FALSE, 0x202u,
                         &ev_trans) == S_OK);
    cb.next_status = SEQ_TRANSLATE_TRANSLATED;
    cb.next_out_event = ev_trans;
    cb.next_hr = S_OK;
    CHECK(stream_deliver(&stream, ev_in, create_ar));
    CHECK(stream.end_count == 2 && cb.translate_count == 2);
    CHECK(cb.last_in_type == ME_STREAM_SEEKED && cb.last_in_event == ev_in);
    CHECK(stream.begin_count == 3 && stream.pending_cb != NULL);
    CHECK(meg_get_event(remote, MF_EVENT_NO_WAIT, &got) == S_OK && got == ev_trans && got != ev_in);
    CHECK(check_ui4_event(got, ME_STREAM_FORMAT_CHANGED, &GUID_EXT_TRANS_G, S_FALSE, 0x202u));
    com_release(got);
    got = NULL;
    CHECK(meg_get_event(remote, MF_EVENT_NO_WAIT, &got) == MF_E_NO_EVENTS_AVAILABLE_HR);

    // 5. Status 2: drop event without queuing, keep pump armed for follow-up delivery.
    void *ev_drop = NULL, *ev_after = NULL;
    CHECK(make_ui4_event(create_ev, ME_STREAM_STOPPED, &GUID_ZERO_G, S_OK, 0x301u, &ev_drop) ==
          S_OK);
    CHECK(make_ui4_event(create_ev, ME_END_OF_STREAM, &GUID_ZERO_G, S_OK, 0x401u, &ev_after) ==
          S_OK);
    cb.next_status = SEQ_TRANSLATE_DROP;
    cb.next_out_event = NULL;
    cb.next_hr = S_OK;
    CHECK(stream_deliver(&stream, ev_drop, create_ar));
    CHECK(stream.end_count == 3 && cb.translate_count == 3);
    CHECK(cb.last_in_type == ME_STREAM_STOPPED && cb.last_in_event == ev_drop);
    CHECK(stream.begin_count == 4 && stream.pending_cb != NULL);
    CHECK(meg_get_event(remote, MF_EVENT_NO_WAIT, &got) == MF_E_NO_EVENTS_AVAILABLE_HR);

    cb.next_status = SEQ_TRANSLATE_ORIGINAL;
    CHECK(stream_deliver(&stream, ev_after, create_ar));
    CHECK(stream.end_count == 4 && cb.translate_count == 4);
    CHECK(stream.begin_count == 5 && stream.pending_cb != NULL);
    CHECK(meg_get_event(remote, MF_EVENT_NO_WAIT, &got) == S_OK && got == ev_after);
    CHECK(check_ui4_event(got, ME_END_OF_STREAM, &GUID_ZERO_G, S_OK, 0x401u));
    com_release(got);
    got = NULL;

    // 6. MEMediaSample (0xd5 = 213) fast-path bypasses TranslateEvent and queues directly.
    void *ev_sample = NULL;
    CHECK(make_ui4_event(create_ev, ME_MEDIA_SAMPLE, &GUID_ZERO_G, S_OK, 0x501u, &ev_sample) ==
          S_OK);
    cb.next_status = SEQ_TRANSLATE_DROP;
    CHECK(stream_deliver(&stream, ev_sample, create_ar));
    CHECK(stream.end_count == 5 && cb.translate_count == 4);
    CHECK(stream.begin_count == 6 && stream.pending_cb != NULL);
    CHECK(meg_get_event(remote, MF_EVENT_NO_WAIT, &got) == S_OK && got == ev_sample);
    CHECK(check_ui4_event(got, ME_MEDIA_SAMPLE, &GUID_ZERO_G, S_OK, 0x501u));
    com_release(got);
    got = NULL;

    // 7. Bounded BeginGetEvent / EndGetEvent on the remote stream.
    void *ev_paused = NULL;
    CHECK(make_ui4_event(create_ev, ME_STREAM_PAUSED, &GUID_ZERO_G, S_OK, 0x601u, &ev_paused) ==
          S_OK);
    cb.next_status = SEQ_TRANSLATE_ORIGINAL;
    CHECK(stream_deliver(&stream, ev_paused, create_ar));
    CHECK(cb.translate_count == 5 && stream.begin_count == 7);
    CHECK(meg_begin_get_event(remote, &out_cb, &token) == S_OK);
    CHECK(WaitForSingleObject(out_cb.done, 5000) == WAIT_OBJECT_0);
    CHECK(out_cb.invoke_count == 1 && out_cb.result != NULL);
    void *got_state = NULL;
    CHECK(async_res_get_state(out_cb.result, &got_state) == S_OK && got_state == &token);
    com_release(got_state);
    CHECK(meg_end_get_event(remote, out_cb.result, &got) == S_OK && got == ev_paused);
    CHECK(check_ui4_event(got, ME_STREAM_PAUSED, &GUID_ZERO_G, S_OK, 0x601u));
    com_release(got);
    got = NULL;
    com_release(out_cb.result);
    out_cb.result = NULL;

    // 8. RequestSample forwarding (non-null token, NULL token, and error propagation).
    stream.request_sample_hr = S_OK;
    CHECK(stream_request_sample(remote, &token) == S_OK);
    CHECK(stream.request_sample_count == 1 && stream.last_token == &token);
    CHECK(stream_request_sample(remote, NULL) == S_OK);
    CHECK(stream.request_sample_count == 2 && stream.last_token == NULL);
    stream.request_sample_hr = MF_E_END_OF_STREAM_HR;
    CHECK(stream_request_sample(remote, &token) == MF_E_END_OF_STREAM_HR);
    CHECK(stream.request_sample_count == 3 && stream.last_token == &token);

    // 9. Queue one unconsumed event, then Shutdown: flushes queue, releases stream & callback,
    // rejects event generator ops with MF_E_SHUTDOWN, and stops RequestSample forwarding.
    void *ev_flush = NULL;
    CHECK(make_ui4_event(create_ev, ME_STREAM_STARTED, &GUID_ZERO_G, S_OK, 0x701u, &ev_flush) ==
          S_OK);
    cb.next_status = SEQ_TRANSLATE_ORIGINAL;
    CHECK(stream_deliver(&stream, ev_flush, create_ar));
    CHECK(stream.ref >= 2 && cb.ref >= 2);

    CHECK(shutdown_call(shutdown) == S_OK);
    DWORD sh_status = 0x55555555u;
    CHECK(shutdown_get_status(shutdown, &sh_status) == S_OK);
    CHECK(shutdown_call(shutdown) == S_OK);
    CHECK(stream.ref == 1 && cb.ref == 1);

    CHECK(meg_get_event(remote, MF_EVENT_NO_WAIT, &got) == MF_E_SHUTDOWN_HR);
    CHECK(meg_begin_get_event(remote, &out_cb, NULL) == MF_E_SHUTDOWN_HR);
    CHECK(meg_queue_event(remote, ME_STREAM_STARTED, &GUID_ZERO_G, S_OK, NULL) == MF_E_SHUTDOWN_HR);

    // Retail mfcore.dll 22621.382 Shutdown nulls m_pStream without setting m_fShutdown,
    // so RequestSample returns MF_E_END_OF_STREAM; accept MF_E_SHUTDOWN too.
    HRESULT post_rs = stream_request_sample(remote, &token);
    CHECK((post_rs == MF_E_END_OF_STREAM_HR || post_rs == MF_E_SHUTDOWN_HR) &&
          stream.request_sample_count == 3);

    stream_cancel_pending(&stream);
    com_release(shutdown);
    CHECK(com_release(remote) == 0);

    // 10. TranslateEvent failure suppresses delivery and stops re-arming BeginGetEvent.
    LocalStream stream2;
    LocalCallback cb2;
    stream_init(&stream2);
    callback_init(&cb2);
    void *remote2 = NULL, *shutdown2 = NULL, *ev_fail = NULL;
    CHECK(create_remote(&stream2, &cb2, &remote2) == S_OK && remote2 != NULL);
    CHECK(com_qi(remote2, &IID_SHUTDOWN_G, &shutdown2) == S_OK && shutdown2 != NULL);
    CHECK(make_ui4_event(create_ev, ME_STREAM_STARTED, &GUID_ZERO_G, S_OK, 0x801u, &ev_fail) ==
          S_OK);
    cb2.next_hr = E_FAIL;
    cb2.next_status = SEQ_TRANSLATE_ORIGINAL;
    CHECK(stream_deliver(&stream2, ev_fail, create_ar));
    CHECK(cb2.translate_count == 1 && stream2.end_count == 1);
    CHECK(stream2.begin_count == 1 && stream2.pending_cb == NULL);
    CHECK(meg_get_event(remote2, MF_EVENT_NO_WAIT, &got) == MF_E_NO_EVENTS_AVAILABLE_HR);
    CHECK(shutdown_call(shutdown2) == S_OK);
    stream_cancel_pending(&stream2);
    com_release(shutdown2);
    CHECK(com_release(remote2) == 0);
    CHECK(stream2.ref == 1 && cb2.ref == 1);

    com_release(ev_fail);
    com_release(ev_flush);
    com_release(ev_paused);
    com_release(ev_sample);
    com_release(ev_after);
    com_release(ev_drop);
    com_release(ev_trans);
    com_release(ev_in);
    com_release(ev_orig);

    CHECK(mf_shutdown() == S_OK);
    CloseHandle(out_cb.done);
    CHECK(stream.ref == 1 && cb.ref == 1 && token.ref == 1);
    co_uninit();

    FreeLibrary(mf);
    FreeLibrary(mfplat);
    FreeLibrary(ole32);
    puts("PASS zero_seq523");
    return 0;
}
