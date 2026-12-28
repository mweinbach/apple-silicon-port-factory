// Win64 guest test for verified Media Foundation providers:
// mf.dll!MFCreateNetSchemePlugin (IMFSchemeHandler + IMFNetSchemeHandlerConfig)
// and mf.dll!MFCreateRemoteDesktopPlugin (IMFRemoteDesktopPlugin).
// Strictly guest-local: exercises local file:// WAV resolution and topology
// normalization without contacting real networks or Terminal Services.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <mfobjects.h>

typedef HRESULT (WINAPI *pfn_MFStartup)(ULONG version, DWORD flags);
typedef HRESULT (WINAPI *pfn_MFShutdown)(void);
typedef HRESULT (WINAPI *pfn_MFCreateAttributes)(IMFAttributes **ppAttrs, UINT32 initial);
typedef HRESULT (WINAPI *pfn_MFCreateURLFromPath)(LPCWSTR path, LPWSTR *outUrl);
typedef HRESULT (WINAPI *pfn_MFCreateTopology)(void **ppTopo);
typedef HRESULT (WINAPI *pfn_MFCreateTopologyNode)(DWORD nodeType, void **ppNode);
typedef HRESULT (WINAPI *pfn_MFCreateNetSchemePlugin)(REFIID riid, LPVOID *ppvHandler);
typedef HRESULT (WINAPI *pfn_MFCreateRemoteDesktopPlugin)(void **ppPlugin);
typedef void    (WINAPI *pfn_CoTaskMemFree)(LPVOID pv);

// Verified Windows SDK mfidl.h / mfobjects.h constants & GUIDs.
#define ZM_MF_VERSION 0x00020070u
#define ZM_MFSTARTUP_NOSOCKET 1u

#define ZM_MF_RESOLUTION_MEDIASOURCE 0x00000001u
#define ZM_MF_RESOLUTION_BYTESTREAM  0x00000002u

#define ZM_MF_OBJECT_MEDIASOURCE 0u
#define ZM_MF_OBJECT_BYTESTREAM  1u
#define ZM_MF_OBJECT_INVALID     2u

#define ZM_MFNETSOURCE_FILE 3u

#define ZM_MF_TOPOLOGY_OUTPUT_NODE       0u
#define ZM_MF_TOPOLOGY_SOURCESTREAM_NODE 1u
#define ZM_MF_TOPOLOGY_TRANSFORM_NODE    2u

#define ZM_MFTOPOLOGY_DXVA_NONE          1u
#define ZM_MFTOPOLOGY_DXVA_FULL          2u
#define ZM_MFTOPOLOGY_HWMODE_SW_ONLY     0u
#define ZM_MFTOPOLOGY_HWMODE_USE_HW      1u

#define ZM_MF_E_UNEXPECTED ((HRESULT)0xC00D36BBL)
#define ZM_MF_E_UNSUPPORTED_SCHEME ((HRESULT)0xC00D36C3L)
#define ZM_MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS ((HRESULT)0xC00D36F1L)

static const GUID ZM_IID_IUnknown =
    {0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID ZM_IID_IMFAttributes =
    {0x2cd2d921, 0xc447, 0x44a7, {0xa1, 0x3c, 0x4a, 0xda, 0xbf, 0xc2, 0x47, 0xe3}};
static const GUID ZM_IID_IMFAsyncCallback =
    {0xa27003cf, 0x2354, 0x4f2a, {0x8d, 0x6a, 0xab, 0x7c, 0xff, 0x15, 0x43, 0x7e}};
static const GUID ZM_IID_IMFByteStream =
    {0xad4c1b00, 0x4bf7, 0x422f, {0x91, 0x75, 0x75, 0x66, 0x93, 0xd9, 0x13, 0x0d}};
static const GUID ZM_IID_IMFMediaSource =
    {0x279a808d, 0xaec7, 0x40c8, {0x9c, 0x6b, 0xa6, 0xb4, 0x92, 0xc7, 0x8a, 0x66}};
static const GUID ZM_IID_IMFSchemeHandler =
    {0x6d4c7b74, 0x52a0, 0x4bb7, {0xb0, 0xdb, 0x55, 0xf2, 0x9f, 0x47, 0xa6, 0x68}};
static const GUID ZM_IID_IMFNetSchemeHandlerConfig =
    {0x7be19e73, 0xc9bf, 0x468a, {0xac, 0x5a, 0xa5, 0xe8, 0x65, 0x3b, 0xec, 0x87}};
static const GUID ZM_IID_IMFRemoteDesktopPlugin =
    {0x1cde6309, 0xcae0, 0x4940, {0x90, 0x7e, 0xc1, 0xec, 0x9c, 0x3d, 0x1d, 0x4a}};
static const GUID ZM_MF_TOPOLOGY_DXVA_MODE =
    {0x1e8d34f6, 0xf5ab, 0x4e23, {0xbb, 0x88, 0x87, 0x4a, 0xa3, 0xa1, 0xa7, 0x4d}};
static const GUID ZM_MF_TOPOLOGY_HARDWARE_MODE =
    {0xd2d362fd, 0x4e4f, 0x4191, {0xa5, 0x79, 0xc6, 0x18, 0xb6, 0x67, 0x06, 0xaf}};
static const GUID ZM_MF_TOPONODE_D3DAWARE =
    {0x494bbced, 0xb031, 0x4e38, {0x97, 0xc4, 0xd5, 0x42, 0x2d, 0xd6, 0x18, 0xdc}};

// Minimal COM vtables matching mfidl.h / mfobjects.h.
typedef struct IMFSchemeHandlerMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *BeginCreateObject)(
        void *, LPCWSTR, DWORD, void *, IUnknown **, void *, IUnknown *);
    HRESULT (STDMETHODCALLTYPE *EndCreateObject)(void *, void *, DWORD *, IUnknown **);
    HRESULT (STDMETHODCALLTYPE *CancelObjectCreation)(void *, IUnknown *);
} IMFSchemeHandlerMiniVtbl;
typedef struct { const IMFSchemeHandlerMiniVtbl *lpVtbl; } IMFSchemeHandlerMini;

typedef struct IMFNetSchemeHandlerConfigMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetNumberOfSupportedProtocols)(void *, ULONG *);
    HRESULT (STDMETHODCALLTYPE *GetSupportedProtocolType)(void *, ULONG, DWORD *);
    HRESULT (STDMETHODCALLTYPE *ResetProtocolRolloverSettings)(void *);
} IMFNetSchemeHandlerConfigMiniVtbl;
typedef struct { const IMFNetSchemeHandlerConfigMiniVtbl *lpVtbl; } IMFNetSchemeHandlerConfigMini;

typedef struct IMFRemoteDesktopPluginMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *UpdateTopology)(void *, void *);
} IMFRemoteDesktopPluginMiniVtbl;
typedef struct { const IMFRemoteDesktopPluginMiniVtbl *lpVtbl; } IMFRemoteDesktopPluginMini;

typedef struct IMFByteStreamMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetCapabilities)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetLength)(void *, QWORD *);
    HRESULT (STDMETHODCALLTYPE *SetLength)(void *, QWORD);
    HRESULT (STDMETHODCALLTYPE *GetCurrentPosition)(void *, QWORD *);
    HRESULT (STDMETHODCALLTYPE *SetCurrentPosition)(void *, QWORD);
    HRESULT (STDMETHODCALLTYPE *IsEndOfStream)(void *, BOOL *);
    HRESULT (STDMETHODCALLTYPE *Read)(void *, BYTE *, ULONG, ULONG *);
} IMFByteStreamMiniVtbl;
typedef struct { const IMFByteStreamMiniVtbl *lpVtbl; } IMFByteStreamMini;

typedef struct IMFTopologyMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    void *attr_slots_3_to_6[4];
    HRESULT (STDMETHODCALLTYPE *GetUINT32)(void *, REFGUID, UINT32 *);
    void *attr_slots_8_to_20[13];
    HRESULT (STDMETHODCALLTYPE *SetUINT32)(void *, REFGUID, UINT32);
    void *attr_slots_22_to_32[11];
    HRESULT (STDMETHODCALLTYPE *GetTopologyID)(void *, UINT64 *);
    HRESULT (STDMETHODCALLTYPE *AddNode)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *RemoveNode)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *GetNodeCount)(void *, WORD *);
    HRESULT (STDMETHODCALLTYPE *GetNode)(void *, WORD, void **);
} IMFTopologyMiniVtbl;
typedef struct { const IMFTopologyMiniVtbl *lpVtbl; } IMFTopologyMini;

typedef struct IMFTopologyNodeMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    void *attr_slots_3_to_6[4];
    HRESULT (STDMETHODCALLTYPE *GetUINT32)(void *, REFGUID, UINT32 *);
    void *attr_slots_8_to_20[13];
    HRESULT (STDMETHODCALLTYPE *SetUINT32)(void *, REFGUID, UINT32);
    void *attr_slots_22_to_32[11];
    void *node_slots_33_to_39[7];
    HRESULT (STDMETHODCALLTYPE *ConnectOutput)(void *, DWORD, void *, DWORD);
} IMFTopologyNodeMiniVtbl;
typedef struct { const IMFTopologyNodeMiniVtbl *lpVtbl; } IMFTopologyNodeMini;

// Guest IMFAsyncCallback implementation that stores the IMFAsyncResult and signals an event.
typedef struct GuestAsyncCbVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetParameters)(void *, DWORD *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *Invoke)(void *, void *);
} GuestAsyncCbVtbl;

typedef struct GuestAsyncCb {
    const GuestAsyncCbVtbl *lpVtbl;
    LONG refs;
    HANDLE event;
    IUnknown *result;
} GuestAsyncCb;

static HRESULT STDMETHODCALLTYPE guest_cb_qi(void *iface, REFIID riid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (!riid) return E_POINTER;
    if (memcmp(riid, &ZM_IID_IUnknown, sizeof(GUID)) == 0 ||
        memcmp(riid, &ZM_IID_IMFAsyncCallback, sizeof(GUID)) == 0) {
        GuestAsyncCb *self = (GuestAsyncCb *)iface;
        InterlockedIncrement(&self->refs);
        *out = iface;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE guest_cb_addref(void *iface) {
    GuestAsyncCb *self = (GuestAsyncCb *)iface;
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG STDMETHODCALLTYPE guest_cb_release(void *iface) {
    GuestAsyncCb *self = (GuestAsyncCb *)iface;
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT STDMETHODCALLTYPE guest_cb_params(void *iface, DWORD *flags, DWORD *queue) {
    (void)iface;
    (void)flags;
    (void)queue;
    return E_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE guest_cb_invoke(void *iface, void *async_result) {
    GuestAsyncCb *self = (GuestAsyncCb *)iface;
    if (!async_result) return E_POINTER;
    IUnknown *res = (IUnknown *)async_result;
    res->lpVtbl->AddRef(res);
    self->result = res;
    SetEvent(self->event);
    return S_OK;
}

static const GuestAsyncCbVtbl g_guest_cb_vtbl = {
    guest_cb_qi,
    guest_cb_addref,
    guest_cb_release,
    guest_cb_params,
    guest_cb_invoke,
};

static int write_synth_wav(WCHAR *path_out, size_t cap) {
    static const BYTE wav_bytes[62] = {
        'R','I','F','F', 0x36,0x00,0x00,0x00, 'W','A','V','E',
        'J','U','N','K', 0x01,0x00,0x00,0x00, 'a', 0x00,
        'f','m','t',' ', 0x10,0x00,0x00,0x00,
        0x01,0x00, 0x01,0x00, 0x40,0x1f,0x00,0x00, 0x80,0x3e,0x00,0x00,
        0x02,0x00, 0x10,0x00,
        'd','a','t','a', 0x08,0x00,0x00,0x00,
        0x01,0x02,0x03,0x04, 0x05,0x06,0x07,0x08,
    };
    WCHAR dir[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    if (n == 0 || n >= MAX_PATH - 32) return 0;
    int written = _snwprintf(path_out, cap, L"%lszero_media_%lu.wav", dir, (unsigned long)GetCurrentProcessId());
    if (written <= 0 || (size_t)written >= cap) return 0;
    HANDLE h = CreateFileW(path_out, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD cb = 0;
    BOOL ok = WriteFile(h, wav_bytes, sizeof(wav_bytes), &cb, NULL);
    CloseHandle(h);
    return ok && cb == sizeof(wav_bytes);
}

int main(void) {
    HMODULE mf = LoadLibraryW(L"mf.dll");
    HMODULE mfplat = LoadLibraryW(L"mfplat.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(mf != NULL && mfplat != NULL && ole32 != NULL);

    pfn_MFStartup pMFStartup = (pfn_MFStartup)(void *)GetProcAddress(mfplat, "MFStartup");
    pfn_MFShutdown pMFShutdown = (pfn_MFShutdown)(void *)GetProcAddress(mfplat, "MFShutdown");
    pfn_MFCreateAttributes pMFCreateAttributes =
        (pfn_MFCreateAttributes)(void *)GetProcAddress(mfplat, "MFCreateAttributes");
    pfn_MFCreateURLFromPath pMFCreateURLFromPath =
        (pfn_MFCreateURLFromPath)(void *)GetProcAddress(mfplat, "MFCreateURLFromPath");
    pfn_MFCreateTopology pMFCreateTopology =
        (pfn_MFCreateTopology)(void *)GetProcAddress(mf, "MFCreateTopology");
    pfn_MFCreateTopologyNode pMFCreateTopologyNode =
        (pfn_MFCreateTopologyNode)(void *)GetProcAddress(mf, "MFCreateTopologyNode");
    pfn_MFCreateNetSchemePlugin pMFCreateNetSchemePlugin =
        (pfn_MFCreateNetSchemePlugin)(void *)GetProcAddress(mf, "MFCreateNetSchemePlugin");
    pfn_MFCreateRemoteDesktopPlugin pMFCreateRemoteDesktopPlugin =
        (pfn_MFCreateRemoteDesktopPlugin)(void *)GetProcAddress(mf, "MFCreateRemoteDesktopPlugin");
    pfn_CoTaskMemFree pCoTaskMemFree =
        (pfn_CoTaskMemFree)(void *)GetProcAddress(ole32, "CoTaskMemFree");

    CHECK(pMFStartup && pMFShutdown && pMFCreateAttributes && pMFCreateURLFromPath);
    CHECK(pMFCreateTopology && pMFCreateTopologyNode && pCoTaskMemFree);
    CHECK(pMFCreateNetSchemePlugin && pMFCreateRemoteDesktopPlugin);

    // ------------------------------------------------------------------------
    // 1. mf.dll!MFCreateNetSchemePlugin
    // ------------------------------------------------------------------------
    CHECK(pMFCreateNetSchemePlugin(&ZM_IID_IMFSchemeHandler, NULL) == E_POINTER);
    void *sentinel = (void *)(uintptr_t)1;
    CHECK(pMFCreateNetSchemePlugin(NULL, &sentinel) == E_POINTER);
    CHECK(sentinel == NULL);

    sentinel = (void *)(uintptr_t)1;
    CHECK(pMFCreateNetSchemePlugin(&ZM_IID_IMFAttributes, &sentinel) == E_NOINTERFACE);
    CHECK(sentinel == NULL);

    // Unaligned output pointer + unaligned IID buffer.
    BYTE iid_buf[18];
    memset(iid_buf, 0xAA, sizeof(iid_buf));
    memcpy(iid_buf + 1, &ZM_IID_IMFSchemeHandler, sizeof(GUID));
    BYTE handler_buf[10];
    memset(handler_buf, 0xCC, sizeof(handler_buf));
    CHECK(pMFCreateNetSchemePlugin((REFIID)(iid_buf + 1), (void **)(handler_buf + 1)) == S_OK);
    CHECK(handler_buf[0] == 0xCC && handler_buf[9] == 0xCC);
    IMFSchemeHandlerMini *handler = NULL;
    memcpy(&handler, handler_buf + 1, sizeof(handler));
    CHECK(handler != NULL);

    // Dual-interface QI: IMFSchemeHandler <-> IMFNetSchemeHandlerConfig <-> canonical IUnknown.
    IMFNetSchemeHandlerConfigMini *cfg = NULL;
    CHECK(handler->lpVtbl->QueryInterface(handler, &ZM_IID_IMFNetSchemeHandlerConfig, (void **)&cfg) == S_OK);
    CHECK(cfg != NULL && (void *)cfg != (void *)handler);

    void *unk1 = NULL;
    void *unk2 = NULL;
    CHECK(handler->lpVtbl->QueryInterface(handler, &ZM_IID_IUnknown, &unk1) == S_OK);
    CHECK(cfg->lpVtbl->QueryInterface(cfg, &ZM_IID_IUnknown, &unk2) == S_OK);
    CHECK(unk1 == unk2);
    ((IUnknown *)unk1)->lpVtbl->Release((IUnknown *)unk1);
    ((IUnknown *)unk2)->lpVtbl->Release((IUnknown *)unk2);

    // IMFNetSchemeHandlerConfig protocol queries + negative checks + unaligned outputs.
    CHECK(cfg->lpVtbl->GetNumberOfSupportedProtocols(cfg, NULL) == E_POINTER);
    BYTE count_buf[6];
    memset(count_buf, 0x77, sizeof(count_buf));
    CHECK(cfg->lpVtbl->GetNumberOfSupportedProtocols(cfg, (ULONG *)(count_buf + 1)) == S_OK);
    CHECK(count_buf[0] == 0x77 && count_buf[5] == 0x77);
    ULONG proto_count = 0;
    memcpy(&proto_count, count_buf + 1, sizeof(proto_count));
    CHECK(proto_count == 1u);

    CHECK(cfg->lpVtbl->GetSupportedProtocolType(cfg, 0, NULL) == E_POINTER);
    BYTE proto_buf[6];
    memset(proto_buf, 0x33, sizeof(proto_buf));
    CHECK(cfg->lpVtbl->GetSupportedProtocolType(cfg, 0, (DWORD *)(proto_buf + 1)) == S_OK);
    CHECK(proto_buf[0] == 0x33 && proto_buf[5] == 0x33);
    DWORD proto = 0;
    memcpy(&proto, proto_buf + 1, sizeof(proto));
    CHECK(proto == ZM_MFNETSOURCE_FILE);
    CHECK(cfg->lpVtbl->GetSupportedProtocolType(cfg, 1, &proto) == E_INVALIDARG);
    CHECK(cfg->lpVtbl->ResetProtocolRolloverSettings(cfg) == S_OK);
    cfg->lpVtbl->Release(cfg);

    // Async IMFSchemeHandler checks using a local synthetic WAV file.
    CHECK(pMFStartup(ZM_MF_VERSION, ZM_MFSTARTUP_NOSOCKET) == S_OK);
    WCHAR wav_path[MAX_PATH];
    CHECK(write_synth_wav(wav_path, MAX_PATH));
    LPWSTR wav_url = NULL;
    CHECK(pMFCreateURLFromPath(wav_path, &wav_url) >= 0 && wav_url != NULL);

    HANDLE ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(ev != NULL);
    GuestAsyncCb cb = { &g_guest_cb_vtbl, 1, ev, NULL };

    // Negative checks on BeginCreateObject / CancelObjectCreation.
    IUnknown *cookie = (IUnknown *)(uintptr_t)1;
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, NULL, ZM_MF_RESOLUTION_BYTESTREAM, NULL, &cookie, &cb, NULL) == E_POINTER);
    CHECK(cookie == NULL);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, wav_url, ZM_MF_RESOLUTION_BYTESTREAM, NULL, NULL, NULL, NULL) == E_POINTER);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, wav_url, ZM_MF_RESOLUTION_MEDIASOURCE | ZM_MF_RESOLUTION_BYTESTREAM,
        NULL, NULL, &cb, NULL) == ZM_MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, wav_url, 0, NULL, NULL, &cb, NULL) == E_INVALIDARG);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, L"http://example.invalid/clip.wav", ZM_MF_RESOLUTION_BYTESTREAM,
        NULL, NULL, &cb, NULL) == ZM_MF_E_UNSUPPORTED_SCHEME);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, L"rtsp://example.invalid/clip.wav", ZM_MF_RESOLUTION_BYTESTREAM,
        NULL, NULL, &cb, NULL) == ZM_MF_E_UNSUPPORTED_SCHEME);
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, L"file://remote.invalid/share/clip.wav", ZM_MF_RESOLUTION_BYTESTREAM,
        NULL, NULL, &cb, NULL) == ZM_MF_E_UNSUPPORTED_SCHEME);
    CHECK(handler->lpVtbl->CancelObjectCreation(handler, NULL) == E_UNEXPECTED);

    // Positive #1: resolve local file:/// URL to IMFByteStream.
    cookie = NULL;
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, wav_url, ZM_MF_RESOLUTION_BYTESTREAM, NULL, &cookie, &cb, NULL) == S_OK);
    CHECK(cookie != NULL);
    CHECK(WaitForSingleObject(ev, 5000) == WAIT_OBJECT_0);
    CHECK(cb.result != NULL);
    CHECK(handler->lpVtbl->CancelObjectCreation(handler, cookie) == ZM_MF_E_UNEXPECTED);
    cookie->lpVtbl->Release(cookie);

    DWORD obj_type = ZM_MF_OBJECT_INVALID;
    IUnknown *obj = NULL;
    CHECK(handler->lpVtbl->EndCreateObject(handler, cb.result, &obj_type, &obj) == S_OK);
    CHECK(obj_type == ZM_MF_OBJECT_BYTESTREAM && obj != NULL);
    IUnknown *duplicate = obj;
    CHECK(handler->lpVtbl->EndCreateObject(handler, cb.result, &obj_type, &duplicate) == E_UNEXPECTED);
    CHECK(duplicate == NULL);
    cb.result->lpVtbl->Release(cb.result);
    cb.result = NULL;

    IMFByteStreamMini *bs = NULL;
    CHECK(obj->lpVtbl->QueryInterface(obj, &ZM_IID_IMFByteStream, (void **)&bs) == S_OK);
    obj->lpVtbl->Release(obj);
    QWORD bs_len = 0;
    CHECK(bs->lpVtbl->GetLength(bs, &bs_len) == S_OK && bs_len == 62u);
    BYTE head[4] = {0};
    ULONG got = 0;
    CHECK(bs->lpVtbl->Read(bs, head, 4, &got) == S_OK && got == 4u);
    CHECK(memcmp(head, "RIFF", 4) == 0);
    bs->lpVtbl->Release(bs);

    // Positive #2: resolve local file:/// URL to IMFMediaSource.
    CHECK(handler->lpVtbl->BeginCreateObject(
        handler, wav_url, ZM_MF_RESOLUTION_MEDIASOURCE, NULL, NULL, &cb, NULL) == S_OK);
    CHECK(WaitForSingleObject(ev, 5000) == WAIT_OBJECT_0);
    CHECK(cb.result != NULL);
    obj_type = ZM_MF_OBJECT_INVALID;
    obj = NULL;
    CHECK(handler->lpVtbl->EndCreateObject(handler, cb.result, &obj_type, &obj) == S_OK);
    CHECK(obj_type == ZM_MF_OBJECT_MEDIASOURCE && obj != NULL);
    cb.result->lpVtbl->Release(cb.result);
    cb.result = NULL;

    void *media_src = NULL;
    CHECK(obj->lpVtbl->QueryInterface(obj, &ZM_IID_IMFMediaSource, &media_src) == S_OK);
    CHECK(media_src != NULL);
    ((IUnknown *)media_src)->lpVtbl->Release((IUnknown *)media_src);
    obj->lpVtbl->Release(obj);

    CloseHandle(ev);
    pCoTaskMemFree(wav_url);
    DeleteFileW(wav_path);
    CHECK(handler->lpVtbl->Release(handler) == 0);
    CHECK(pMFShutdown() == S_OK);

    // ------------------------------------------------------------------------
    // 2. mf.dll!MFCreateRemoteDesktopPlugin
    // ------------------------------------------------------------------------
    CHECK(pMFCreateRemoteDesktopPlugin(NULL) == E_POINTER);

    BYTE rdp_buf[10];
    memset(rdp_buf, 0xD5, sizeof(rdp_buf));
    CHECK(pMFCreateRemoteDesktopPlugin((void **)(rdp_buf + 1)) == S_OK);
    CHECK(rdp_buf[0] == 0xD5 && rdp_buf[9] == 0xD5);
    IMFRemoteDesktopPluginMini *rdp = NULL;
    memcpy(&rdp, rdp_buf + 1, sizeof(rdp));
    CHECK(rdp != NULL);

    void *rdp_qi = NULL;
    CHECK(rdp->lpVtbl->QueryInterface(rdp, &ZM_IID_IMFRemoteDesktopPlugin, &rdp_qi) == S_OK);
    CHECK(rdp_qi == (void *)rdp);
    ((IUnknown *)rdp_qi)->lpVtbl->Release((IUnknown *)rdp_qi);

    sentinel = (void *)(uintptr_t)1;
    CHECK(rdp->lpVtbl->QueryInterface(rdp, &ZM_IID_IMFAttributes, &sentinel) == E_NOINTERFACE);
    CHECK(sentinel == NULL);

    // Negative checks on UpdateTopology.
    CHECK(rdp->lpVtbl->UpdateTopology(rdp, NULL) == E_POINTER);
    IMFAttributes *attrs = NULL;
    CHECK(pMFCreateAttributes(&attrs, 1) == S_OK && attrs != NULL);
    CHECK(rdp->lpVtbl->UpdateTopology(rdp, attrs) == E_NOINTERFACE);
    IMFAttributes_Release(attrs);

    // Positive check: normalize topology DXVA/hardware mode and node D3D awareness.
    IMFTopologyMini *topo = NULL;
    CHECK(pMFCreateTopology((void **)&topo) == S_OK && topo != NULL);
    CHECK(topo->lpVtbl->SetUINT32(topo, &ZM_MF_TOPOLOGY_DXVA_MODE, ZM_MFTOPOLOGY_DXVA_FULL) == S_OK);
    CHECK(topo->lpVtbl->SetUINT32(topo, &ZM_MF_TOPOLOGY_HARDWARE_MODE, ZM_MFTOPOLOGY_HWMODE_USE_HW) == S_OK);

    IMFTopologyNodeMini *n_src = NULL;
    IMFTopologyNodeMini *n_xform = NULL;
    IMFTopologyNodeMini *n_out = NULL;
    CHECK(pMFCreateTopologyNode(ZM_MF_TOPOLOGY_SOURCESTREAM_NODE, (void **)&n_src) == S_OK);
    CHECK(pMFCreateTopologyNode(ZM_MF_TOPOLOGY_TRANSFORM_NODE, (void **)&n_xform) == S_OK);
    CHECK(pMFCreateTopologyNode(ZM_MF_TOPOLOGY_OUTPUT_NODE, (void **)&n_out) == S_OK);

    CHECK(n_src->lpVtbl->SetUINT32(n_src, &ZM_MF_TOPONODE_D3DAWARE, 1) == S_OK);
    CHECK(n_xform->lpVtbl->SetUINT32(n_xform, &ZM_MF_TOPONODE_D3DAWARE, 1) == S_OK);
    CHECK(n_out->lpVtbl->SetUINT32(n_out, &ZM_MF_TOPONODE_D3DAWARE, 1) == S_OK);

    CHECK(topo->lpVtbl->AddNode(topo, n_src) == S_OK);
    CHECK(topo->lpVtbl->AddNode(topo, n_xform) == S_OK);
    CHECK(topo->lpVtbl->AddNode(topo, n_out) == S_OK);
    CHECK(n_src->lpVtbl->ConnectOutput(n_src, 0, n_xform, 0) == S_OK);
    CHECK(n_xform->lpVtbl->ConnectOutput(n_xform, 0, n_out, 0) == S_OK);

    CHECK(rdp->lpVtbl->UpdateTopology(rdp, topo) == S_OK);

    UINT32 val = 99u;
    CHECK(topo->lpVtbl->GetUINT32(topo, &ZM_MF_TOPOLOGY_DXVA_MODE, &val) == S_OK);
    CHECK(val == ZM_MFTOPOLOGY_DXVA_NONE);
    CHECK(topo->lpVtbl->GetUINT32(topo, &ZM_MF_TOPOLOGY_HARDWARE_MODE, &val) == S_OK);
    CHECK(val == ZM_MFTOPOLOGY_HWMODE_SW_ONLY);

    CHECK(n_src->lpVtbl->GetUINT32(n_src, &ZM_MF_TOPONODE_D3DAWARE, &val) == S_OK && val == 1u);
    CHECK(n_xform->lpVtbl->GetUINT32(n_xform, &ZM_MF_TOPONODE_D3DAWARE, &val) == S_OK && val == 0u);
    CHECK(n_out->lpVtbl->GetUINT32(n_out, &ZM_MF_TOPONODE_D3DAWARE, &val) == S_OK && val == 0u);

    WORD count = 0;
    CHECK(topo->lpVtbl->GetNodeCount(topo, &count) == S_OK && count == 3u);

    n_out->lpVtbl->Release(n_out);
    n_xform->lpVtbl->Release(n_xform);
    n_src->lpVtbl->Release(n_src);
    topo->lpVtbl->Release(topo);
    CHECK(rdp->lpVtbl->Release(rdp) == 0);

    puts("PASS zero_media");
    return 0;
}
