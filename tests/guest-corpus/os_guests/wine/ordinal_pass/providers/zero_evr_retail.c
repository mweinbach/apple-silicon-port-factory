// Dynamic Win64 guest test for verified guest-local evr.dll retail export:
//   evr.dll!MFCreateVideoPresenter2
// Withheld row (must remain a distinct stub):
//   evr.dll!MFCreateVideoOTA
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>

typedef HRESULT (WINAPI *fn_MFCreateVideoPresenter2)(
    IUnknown *pOwner,
    REFIID riidDevice,
    REFIID riid,
    void **ppVideoPresenter);

typedef struct {
    float left;
    float top;
    float right;
    float bottom;
} EvrNormRect;

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
} EvrUnkVtbl;
typedef struct { const EvrUnkVtbl *lpVtbl; } EvrUnk;

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *OnClockStart)(void *, LONGLONG, LONGLONG);
    HRESULT (STDMETHODCALLTYPE *OnClockStop)(void *, LONGLONG);
    HRESULT (STDMETHODCALLTYPE *OnClockPause)(void *, LONGLONG);
    HRESULT (STDMETHODCALLTYPE *OnClockRestart)(void *, LONGLONG);
    HRESULT (STDMETHODCALLTYPE *OnClockSetRate)(void *, LONGLONG, float);
    HRESULT (STDMETHODCALLTYPE *ProcessMessage)(void *, DWORD, ULONG_PTR);
    HRESULT (STDMETHODCALLTYPE *GetCurrentMediaType)(void *, void **);
} EvrPresenterVtbl;
typedef struct { const EvrPresenterVtbl *lpVtbl; } EvrPresenter;

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetNativeVideoSize)(void *, SIZE *, SIZE *);
    HRESULT (STDMETHODCALLTYPE *GetIdealVideoSize)(void *, SIZE *, SIZE *);
    HRESULT (STDMETHODCALLTYPE *SetVideoPosition)(void *, const EvrNormRect *, const RECT *);
    HRESULT (STDMETHODCALLTYPE *GetVideoPosition)(void *, EvrNormRect *, RECT *);
    HRESULT (STDMETHODCALLTYPE *SetAspectRatioMode)(void *, DWORD);
    HRESULT (STDMETHODCALLTYPE *GetAspectRatioMode)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *SetVideoWindow)(void *, HWND);
    HRESULT (STDMETHODCALLTYPE *GetVideoWindow)(void *, HWND *);
    HRESULT (STDMETHODCALLTYPE *RepaintVideo)(void *);
    HRESULT (STDMETHODCALLTYPE *GetCurrentImage)(void *, BITMAPINFOHEADER *, BYTE **, DWORD *, LONGLONG *);
    HRESULT (STDMETHODCALLTYPE *SetBorderColor)(void *, COLORREF);
    HRESULT (STDMETHODCALLTYPE *GetBorderColor)(void *, COLORREF *);
    HRESULT (STDMETHODCALLTYPE *SetRenderingPrefs)(void *, DWORD);
    HRESULT (STDMETHODCALLTYPE *GetRenderingPrefs)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *SetFullscreen)(void *, BOOL);
    HRESULT (STDMETHODCALLTYPE *GetFullscreen)(void *, BOOL *);
} EvrVdcVtbl;
typedef struct { const EvrVdcVtbl *lpVtbl; } EvrVdc;

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetService)(void *, REFGUID, REFIID, void **);
} EvrGetServiceVtbl;
typedef struct { const EvrGetServiceVtbl *lpVtbl; } EvrGetService;

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *InitServicePointers)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *ReleaseServicePointers)(void *);
} EvrLookupClientVtbl;
typedef struct { const EvrLookupClientVtbl *lpVtbl; } EvrLookupClient;

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetDeviceID)(void *, IID *);
} EvrDeviceIdVtbl;
typedef struct { const EvrDeviceIdVtbl *lpVtbl; } EvrDeviceId;

typedef struct {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetQueueCounts)(void *, UINT32 *, UINT32 *);
} EvrQueueStatsVtbl;
typedef struct { const EvrQueueStatsVtbl *lpVtbl; } EvrQueueStats;

static const GUID LOCAL_GUID_ZERO =
    { 0x00000000, 0x0000, 0x0000, { 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00 } };
static const GUID LOCAL_IID_IUnknown =
    { 0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID LOCAL_IID_IDirect3DDevice9 =
    { 0xd0223b96, 0xbf7a, 0x43fd, { 0x92, 0xbd, 0xa4, 0x3b, 0x0d, 0x82, 0xb9, 0xeb } };
static const GUID LOCAL_IID_IMFVideoPresenter =
    { 0x29aff080, 0x182a, 0x4a5d, { 0xaf, 0x3b, 0x44, 0x8f, 0x3a, 0x63, 0x46, 0xcb } };
static const GUID LOCAL_IID_IMFClockStateSink =
    { 0xf6696e82, 0x74f7, 0x4f3d, { 0xa1, 0x78, 0x8a, 0x5e, 0x09, 0xc3, 0x65, 0x9f } };
static const GUID LOCAL_IID_IMFVideoDisplayControl =
    { 0xa490b1e4, 0xab84, 0x4d31, { 0xa1, 0xb2, 0x18, 0x1e, 0x03, 0xb1, 0x07, 0x7a } };
static const GUID LOCAL_IID_IMFGetService =
    { 0xfa993888, 0x4383, 0x415a, { 0xa9, 0x30, 0xdd, 0x47, 0x2a, 0x8c, 0xf6, 0xf7 } };
static const GUID LOCAL_IID_IMFTopologyServiceLookupClient =
    { 0xfa99388a, 0x4383, 0x415a, { 0xa9, 0x30, 0xdd, 0x47, 0x2a, 0x8c, 0xf6, 0xf7 } };
static const GUID LOCAL_IID_IMFVideoDeviceID =
    { 0xa38d9567, 0x5a9c, 0x4f3c, { 0xb2, 0x93, 0x8e, 0xb4, 0x15, 0xb2, 0x79, 0xba } };
static const GUID LOCAL_IID_IMFVideoPresenter2QueueStats =
    { 0x7ba3cd5d, 0x42e4, 0x4486, { 0x84, 0x5c, 0xe0, 0x2c, 0xa8, 0x93, 0xfa, 0xe9 } };
static const GUID LOCAL_IID_IMFDXGIDeviceManager =
    { 0xeb533d5d, 0x2db6, 0x40f8, { 0x97, 0xa9, 0x49, 0x46, 0x92, 0x01, 0x4f, 0x07 } };
static const GUID LOCAL_MR_VIDEO_RENDER_SERVICE =
    { 0x1092a86c, 0xab1a, 0x459a, { 0xa3, 0x36, 0x83, 0x1f, 0xbc, 0x4d, 0x11, 0xff } };
static const GUID LOCAL_MR_VIDEO_ACCELERATION_SERVICE =
    { 0xefef5175, 0x5c7d, 0x4ce2, { 0xbb, 0xbd, 0x34, 0xff, 0x8b, 0xca, 0x65, 0x54 } };
static const GUID LOCAL_IID_UNKNOWN_BOGUS =
    { 0x11111111, 0x2222, 0x3333, { 0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55 } };

#define LOCAL_MF_E_UNSUPPORTED_SERVICE ((HRESULT)0xC00D36BAUL)
#define LOCAL_MF_E_SHUTDOWN            ((HRESULT)0xC00D3E85UL)

typedef struct {
    const EvrUnkVtbl *lpVtbl;
    ULONG qi_calls;
    ULONG add_ref_calls;
    ULONG release_calls;
    EvrUnk *inner_unk;
} GuestOuter;

static HRESULT STDMETHODCALLTYPE guest_outer_qi(void *self, REFIID riid, void **ppv) {
    GuestOuter *o = (GuestOuter *)self;
    o->qi_calls++;
    if (!ppv || !riid) return E_POINTER;
    if (memcmp(riid, &LOCAL_IID_IUnknown, sizeof(GUID)) == 0) {
        o->add_ref_calls++;
        *ppv = self;
        return S_OK;
    }
    if (o->inner_unk) {
        return o->inner_unk->lpVtbl->QueryInterface(o->inner_unk, riid, ppv);
    }
    *ppv = NULL;
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE guest_outer_add_ref(void *self) {
    GuestOuter *o = (GuestOuter *)self;
    return ++o->add_ref_calls;
}

static ULONG STDMETHODCALLTYPE guest_outer_release(void *self) {
    GuestOuter *o = (GuestOuter *)self;
    return ++o->release_calls;
}

static const EvrUnkVtbl g_outer_vtbl = {
    guest_outer_qi,
    guest_outer_add_ref,
    guest_outer_release,
};

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE evr = LoadLibraryW(L"evr.dll");
    CHECK(k32 != NULL && evr != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(evr));

    fn_MFCreateVideoPresenter2 pMFCreateVideoPresenter2 =
        (fn_MFCreateVideoPresenter2)(void *)GetProcAddress(evr, "MFCreateVideoPresenter2");
    CHECK(pMFCreateVideoPresenter2 != NULL);

    /* Withheld row still resolves to a distinct non-NULL thunk. */
    FARPROC pOTA = GetProcAddress(evr, "MFCreateVideoOTA");
    CHECK(pOTA != NULL);
    CHECK((void *)pOTA != (void *)pMFCreateVideoPresenter2);

    /* 1. Validation & unaligned pointers with flanking sentinel bytes. */
    CHECK(pMFCreateVideoPresenter2(
        NULL, &LOCAL_IID_IDirect3DDevice9, &LOCAL_IID_IMFVideoPresenter, NULL) == E_POINTER);

    BYTE out_buf[sizeof(void *) + 2];
    memset(out_buf, 0xA5, sizeof(out_buf));
    void **unaligned_out = (void **)(void *)(out_buf + 1);
    void *sentinel = (void *)(uintptr_t)0x12345678ULL;
    void *got = NULL;

    /* NULL riidDevice -> E_POINTER without clobbering *ppv. */
    memcpy(unaligned_out, &sentinel, sizeof(sentinel));
    CHECK(pMFCreateVideoPresenter2(
        NULL, NULL, &LOCAL_IID_IMFVideoPresenter, unaligned_out) == E_POINTER);
    memcpy(&got, unaligned_out, sizeof(got));
    CHECK(got == sentinel);

    /* Non-IDirect3DDevice9 riidDevice (including GUID_NULL) -> E_INVALIDARG, *ppv untouched. */
    const GUID *bad_devs[] = { &LOCAL_GUID_ZERO, &LOCAL_IID_IUnknown, &LOCAL_IID_IMFVideoPresenter };
    for (size_t i = 0; i < sizeof(bad_devs) / sizeof(bad_devs[0]); i++) {
        memcpy(unaligned_out, &sentinel, sizeof(sentinel));
        CHECK(pMFCreateVideoPresenter2(
            NULL, bad_devs[i], &LOCAL_IID_IMFVideoPresenter, unaligned_out) == E_INVALIDARG);
        memcpy(&got, unaligned_out, sizeof(got));
        CHECK(got == sentinel);
    }

    /* NULL riid -> E_POINTER and zeroes *ppv. */
    memcpy(unaligned_out, &sentinel, sizeof(sentinel));
    CHECK(pMFCreateVideoPresenter2(
        NULL, &LOCAL_IID_IDirect3DDevice9, NULL, unaligned_out) == E_POINTER);
    memcpy(&got, unaligned_out, sizeof(got));
    CHECK(got == NULL);

    /* Unsupported riid -> E_NOINTERFACE and zeroes *ppv. */
    memcpy(unaligned_out, &sentinel, sizeof(sentinel));
    CHECK(pMFCreateVideoPresenter2(
        NULL, &LOCAL_IID_IDirect3DDevice9, &LOCAL_IID_UNKNOWN_BOGUS, unaligned_out) == E_NOINTERFACE);
    memcpy(&got, unaligned_out, sizeof(got));
    CHECK(got == NULL);

    /* Positive creation with odd-byte unaligned riidDevice, riid, and ppv. */
    BYTE dev_buf[sizeof(GUID) + 2];
    BYTE iid_buf[sizeof(GUID) + 2];
    memset(dev_buf, 0x5A, sizeof(dev_buf));
    memset(iid_buf, 0x3C, sizeof(iid_buf));
    memcpy(dev_buf + 1, &LOCAL_IID_IDirect3DDevice9, sizeof(GUID));
    memcpy(iid_buf + 1, &LOCAL_IID_IMFVideoPresenter, sizeof(GUID));
    memcpy(unaligned_out, &sentinel, sizeof(sentinel));
    CHECK(pMFCreateVideoPresenter2(
        NULL,
        (REFIID)(const void *)(dev_buf + 1),
        (REFIID)(const void *)(iid_buf + 1),
        unaligned_out) == S_OK);
    CHECK(out_buf[0] == 0xA5 && out_buf[sizeof(void *) + 1] == 0xA5);
    EvrPresenter *pres = NULL;
    memcpy(&pres, unaligned_out, sizeof(pres));
    CHECK(pres != NULL);

    /* 2. Canonical IUnknown identity + all interfaces. */
    EvrUnk *unk_base = NULL;
    EvrPresenter *clock_sink = NULL;
    EvrVdc *vdc = NULL;
    EvrGetService *get_svc = NULL;
    EvrLookupClient *svc_client = NULL;
    EvrDeviceId *dev_id = NULL;
    EvrQueueStats *stats = NULL;
    CHECK(pres->lpVtbl->QueryInterface(pres, &LOCAL_IID_IUnknown, (void **)&unk_base) == S_OK);
    CHECK(pres->lpVtbl->QueryInterface(pres, &LOCAL_IID_IMFClockStateSink, (void **)&clock_sink) == S_OK);
    CHECK(pres->lpVtbl->QueryInterface(pres, &LOCAL_IID_IMFVideoDisplayControl, (void **)&vdc) == S_OK);
    CHECK(pres->lpVtbl->QueryInterface(pres, &LOCAL_IID_IMFGetService, (void **)&get_svc) == S_OK);
    CHECK(pres->lpVtbl->QueryInterface(pres, &LOCAL_IID_IMFTopologyServiceLookupClient, (void **)&svc_client) == S_OK);
    CHECK(pres->lpVtbl->QueryInterface(pres, &LOCAL_IID_IMFVideoDeviceID, (void **)&dev_id) == S_OK);
    CHECK(pres->lpVtbl->QueryInterface(pres, &LOCAL_IID_IMFVideoPresenter2QueueStats, (void **)&stats) == S_OK);
    CHECK(unk_base && clock_sink && vdc && get_svc && svc_client && dev_id && stats);

    EvrUnk *ifaces[] = {
        (EvrUnk *)clock_sink, (EvrUnk *)vdc, (EvrUnk *)get_svc,
        (EvrUnk *)svc_client, (EvrUnk *)dev_id, (EvrUnk *)stats
    };
    for (size_t i = 0; i < sizeof(ifaces) / sizeof(ifaces[0]); i++) {
        EvrUnk *u = NULL;
        CHECK(ifaces[i]->lpVtbl->QueryInterface(ifaces[i], &LOCAL_IID_IUnknown, (void **)&u) == S_OK);
        CHECK(u == unk_base);
        u->lpVtbl->Release(u);
    }

    /* IMFVideoDeviceID::GetDeviceID with unaligned output buffer. */
    BYTE dev_out[sizeof(GUID) + 2];
    memset(dev_out, 0xEE, sizeof(dev_out));
    CHECK(dev_id->lpVtbl->GetDeviceID(dev_id, (IID *)(void *)(dev_out + 1)) == S_OK);
    CHECK(dev_out[0] == 0xEE && dev_out[sizeof(GUID) + 1] == 0xEE);
    CHECK(memcmp(dev_out + 1, &LOCAL_IID_IDirect3DDevice9, sizeof(GUID)) == 0);
    CHECK(dev_id->lpVtbl->GetDeviceID(dev_id, NULL) == E_POINTER);

    /* Presenter2 queue-stats interface {7BA3CD5D-...}. */
    CHECK(stats->lpVtbl->GetQueueCounts(stats, NULL, NULL) == S_OK);
    BYTE q_buf[6], f_buf[6];
    memset(q_buf, 0x77, sizeof(q_buf));
    memset(f_buf, 0x88, sizeof(f_buf));
    UINT32 init_q = 99u, init_f = 77u;
    memcpy(q_buf + 1, &init_q, sizeof(init_q));
    memcpy(f_buf + 1, &init_f, sizeof(init_f));
    CHECK(stats->lpVtbl->GetQueueCounts(stats, (UINT32 *)(void *)(q_buf + 1), NULL) == E_POINTER);
    CHECK(stats->lpVtbl->GetQueueCounts(
        stats, (UINT32 *)(void *)(q_buf + 1), (UINT32 *)(void *)(f_buf + 1)) == E_NOTIMPL);
    UINT32 out_q = 1u, out_f = 1u;
    memcpy(&out_q, q_buf + 1, sizeof(out_q));
    memcpy(&out_f, f_buf + 1, sizeof(out_f));
    CHECK(out_q == init_q && out_f == init_f);
    CHECK(q_buf[0] == 0x77 && q_buf[5] == 0x77);
    CHECK(f_buf[0] == 0x88 && f_buf[5] == 0x88);

    /* IMFGetService routing. */
    EvrVdc *svc_vdc = NULL;
    CHECK(get_svc->lpVtbl->GetService(
        get_svc, &LOCAL_MR_VIDEO_RENDER_SERVICE, &LOCAL_IID_IMFVideoDisplayControl, (void **)&svc_vdc) == S_OK);
    CHECK(svc_vdc == vdc);
    svc_vdc->lpVtbl->Release(svc_vdc);

    EvrUnk *dxgi_dm = NULL;
    CHECK(get_svc->lpVtbl->GetService(
        get_svc, &LOCAL_MR_VIDEO_ACCELERATION_SERVICE, &LOCAL_IID_IMFDXGIDeviceManager, (void **)&dxgi_dm) == S_OK);
    CHECK(dxgi_dm != NULL);
    dxgi_dm->lpVtbl->Release(dxgi_dm);

    void *dummy_svc = (void *)(uintptr_t)0x9999ULL;
    CHECK(get_svc->lpVtbl->GetService(
        get_svc, &LOCAL_IID_UNKNOWN_BOGUS, &LOCAL_IID_IUnknown, &dummy_svc) == LOCAL_MF_E_UNSUPPORTED_SERVICE);
    CHECK(dummy_svc == NULL);

    /* IMFVideoDisplayControl round-trip with unaligned rects. */
    CHECK(vdc->lpVtbl->SetVideoWindow(vdc, (HWND)(uintptr_t)0x10042ULL) == S_OK);
    HWND got_hwnd = NULL;
    CHECK(vdc->lpVtbl->GetVideoWindow(vdc, &got_hwnd) == S_OK);
    CHECK(got_hwnd == (HWND)(uintptr_t)0x10042ULL);

    EvrNormRect want_src = { 0.125f, 0.25f, 0.875f, 0.75f };
    RECT want_dst = { 10, 20, 650, 380 };
    BYTE src_in[sizeof(EvrNormRect) + 2], dst_in[sizeof(RECT) + 2];
    BYTE src_out[sizeof(EvrNormRect) + 2], dst_out[sizeof(RECT) + 2];
    memcpy(src_in + 1, &want_src, sizeof(want_src));
    memcpy(dst_in + 1, &want_dst, sizeof(want_dst));
    CHECK(vdc->lpVtbl->SetVideoPosition(
        vdc, (const EvrNormRect *)(const void *)(src_in + 1), (const RECT *)(const void *)(dst_in + 1)) == S_OK);
    CHECK(vdc->lpVtbl->GetVideoPosition(
        vdc, (EvrNormRect *)(void *)(src_out + 1), (RECT *)(void *)(dst_out + 1)) == S_OK);
    CHECK(memcmp(src_out + 1, &want_src, sizeof(want_src)) == 0);
    CHECK(memcmp(dst_out + 1, &want_dst, sizeof(want_dst)) == 0);

    CHECK(vdc->lpVtbl->SetAspectRatioMode(vdc, 2u) == S_OK);
    DWORD got_ar = 0;
    CHECK(vdc->lpVtbl->GetAspectRatioMode(vdc, &got_ar) == S_OK);
    CHECK(got_ar == 2u);

    CHECK(vdc->lpVtbl->SetBorderColor(vdc, 0x00112233u) == S_OK);
    COLORREF got_clr = 0;
    CHECK(vdc->lpVtbl->GetBorderColor(vdc, &got_clr) == S_OK);
    CHECK(got_clr == 0x00112233u);

    CHECK(vdc->lpVtbl->SetFullscreen(vdc, TRUE) == S_OK);
    BOOL got_fs = FALSE;
    CHECK(vdc->lpVtbl->GetFullscreen(vdc, &got_fs) == S_OK);
    CHECK(got_fs == TRUE);

    /* IMFClockStateSink (including float rate via Win64 bridge) + shutdown. */
    CHECK(pres->lpVtbl->OnClockStart(pres, 0, 0) == S_OK);
    CHECK(pres->lpVtbl->OnClockPause(pres, 0) == S_OK);
    CHECK(pres->lpVtbl->OnClockRestart(pres, 0) == S_OK);
    CHECK(pres->lpVtbl->OnClockSetRate(pres, 0, 1.5f) == S_OK);
    CHECK(pres->lpVtbl->OnClockStop(pres, 0) == S_OK);

    CHECK(svc_client->lpVtbl->InitServicePointers(svc_client, (void *)(uintptr_t)0x1000ULL) == E_POINTER);
    CHECK(svc_client->lpVtbl->ReleaseServicePointers(svc_client) == S_OK);
    CHECK(pres->lpVtbl->OnClockStart(pres, 0, 0) == LOCAL_MF_E_SHUTDOWN);

    stats->lpVtbl->Release(stats);
    dev_id->lpVtbl->Release(dev_id);
    svc_client->lpVtbl->Release(svc_client);
    get_svc->lpVtbl->Release(get_svc);
    vdc->lpVtbl->Release(vdc);
    clock_sink->lpVtbl->Release(clock_sink);
    unk_base->lpVtbl->Release(unk_base);
    CHECK(pres->lpVtbl->Release(pres) == 0);

    /* 3. Guest COM aggregation: delegation into guest outer callbacks without refcount cycle. */
    GuestOuter outer = { &g_outer_vtbl, 0, 0, 0, NULL };
    void *agg_out = sentinel;
    CHECK(pMFCreateVideoPresenter2(
        (IUnknown *)&outer, &LOCAL_IID_IDirect3DDevice9, &LOCAL_IID_IMFVideoPresenter, &agg_out) == E_NOINTERFACE);
    CHECK(agg_out == NULL);

    agg_out = sentinel;
    CHECK(pMFCreateVideoPresenter2(
        (IUnknown *)(uintptr_t)0x1000ULL, &LOCAL_IID_IDirect3DDevice9, &LOCAL_IID_IUnknown, &agg_out) == E_POINTER);
    CHECK(agg_out == NULL);

    EvrUnk *inner_unk = NULL;
    CHECK(pMFCreateVideoPresenter2(
        (IUnknown *)&outer, &LOCAL_IID_IDirect3DDevice9, &LOCAL_IID_IUnknown, (void **)&inner_unk) == S_OK);
    CHECK(inner_unk != NULL);
    outer.inner_unk = inner_unk;
    CHECK(outer.add_ref_calls == 0 && outer.release_calls == 0);

    EvrPresenter *agg_pres = NULL;
    CHECK(inner_unk->lpVtbl->QueryInterface(
        inner_unk, &LOCAL_IID_IMFVideoPresenter, (void **)&agg_pres) == S_OK);
    CHECK(agg_pres != NULL);
    CHECK(outer.add_ref_calls == 1);

    EvrUnk *unk_from_agg = NULL;
    CHECK(agg_pres->lpVtbl->QueryInterface(
        agg_pres, &LOCAL_IID_IUnknown, (void **)&unk_from_agg) == S_OK);
    CHECK(unk_from_agg == (EvrUnk *)&outer);
    CHECK(outer.qi_calls == 1 && outer.add_ref_calls == 2);

    EvrVdc *agg_vdc = NULL;
    CHECK(agg_pres->lpVtbl->QueryInterface(
        agg_pres, &LOCAL_IID_IMFVideoDisplayControl, (void **)&agg_vdc) == S_OK);
    CHECK(agg_vdc != NULL);
    CHECK(outer.qi_calls == 2 && outer.add_ref_calls == 3);

    agg_vdc->lpVtbl->Release(agg_vdc);
    unk_from_agg->lpVtbl->Release(unk_from_agg);
    agg_pres->lpVtbl->Release(agg_pres);
    CHECK(outer.release_calls == 3);

    CHECK(inner_unk->lpVtbl->Release(inner_unk) == 0);
    CHECK(outer.release_calls == 3);

    puts("PASS zero_evr_retail");
    return 0;
}
