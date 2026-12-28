// Dynamic Win64 guest test for retail-verified local mf.dll SAMI plugin export:
//   - MFCreateSAMIByteStreamPlugin (CSAMIByteStreamPlugin / IMFByteStreamHandler
//     -> CSAMIMediaSource / IMFMediaSource + IMFGetService + IMFSAMIStyle +
//     IMFMediaStream over local guest files/byte streams, zero networking)
//
// MFCreateLPCMByteStreamPlugin is intentionally left unresolved: retail mf.dll
// delegates it via CoCreateInstance to CLSID_LPCMByteStreamPlugin
// ({3ffb3b8c-eb99-472b-8902-e1c1b05f07cf}, DLNA/network audio/L16 handler in
// mfnetsrc.dll), which has 0/235 MSDL builds, no SDK/Wine ABI documentation,
// and falls under excluded networking.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define PAGE_STRIDE 0x4000u
#define MF_VERSION_VAL 0x00020070u

#define MF_RESOLUTION_MEDIASOURCE_VAL 0x00000001u
#define MF_RESOLUTION_BYTESTREAM_VAL  0x00000002u
#define MF_OBJECT_MEDIASOURCE_VAL     0u
#define MF_OBJECT_INVALID_VAL         2u
#define MF_ACCESSMODE_READ_VAL        1u
#define MF_OPENMODE_FAIL_VAL          0u
#define MF_EVENT_FLAG_NO_WAIT_VAL     1u

#define ME_SOURCE_STARTED_VAL  201u
#define ME_SOURCE_SEEKED_VAL   203u
#define ME_NEW_STREAM_VAL      205u
#define ME_UPDATED_STREAM_VAL  206u
#define ME_MEDIA_SAMPLE_VAL    213u
#define ME_STREAM_STARTED_VAL  202u
#define ME_STREAM_SEEKED_VAL   204u

#define HR_OK                         ((HRESULT)0x00000000L)
#define HR_NOINTERFACE                ((HRESULT)0x80004002L)
#define HR_POINTER                    ((HRESULT)0x80004003L)
#define HR_UNEXPECTED                 ((HRESULT)0x8000FFFFL)
#define HR_INVALIDARG                 ((HRESULT)0x80070057L)
#define HR_MF_UNSUPPORTED_SERVICE     ((HRESULT)0xC00D36BAL)
#define HR_MF_INVALID_FILE_FORMAT     ((HRESULT)0xC00D36BEL)
#define HR_MF_UNSUPPORTED_SCHEME      ((HRESULT)0xC00D36C3L)
#define HR_MF_CANNOT_PARSE_BYTESTREAM ((HRESULT)0xC00D36F0L)
#define HR_MF_MUTUALLY_EXCLUSIVE      ((HRESULT)0xC00D36F1L)
#define HR_MF_INVALID_STATE_TRANS     ((HRESULT)0xC00D3E82L)
#define HR_MF_SHUTDOWN                ((HRESULT)0xC00D3E85L)

typedef HRESULT (WINAPI *PFN_MFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PFN_MFShutdown)(void);
typedef HRESULT (WINAPI *PFN_MFCreateFile)(DWORD, DWORD, DWORD, LPCWSTR, void **);
typedef HRESULT (WINAPI *PFN_MFCreateSAMIByteStreamPlugin)(const GUID *, void **);
typedef void    (WINAPI *PFN_CoTaskMemFree)(void *);
typedef HRESULT (WINAPI *PFN_PropVariantClear)(void *);

static const GUID kGuidNull = { 0u, 0u, 0u, { 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u } };
static const GUID kIidUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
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
static const GUID kIidMfGetService = {
    0xfa993888u, 0x4383u, 0x415au,
    { 0xa9u, 0x30u, 0xddu, 0x47u, 0x2au, 0x8cu, 0xf6u, 0xf7u }
};
static const GUID kIidMfSamiStyle = {
    0xa7e025ddu, 0x5303u, 0x4a62u,
    { 0x89u, 0xd6u, 0xe7u, 0x47u, 0xe1u, 0xefu, 0xacu, 0x73u }
};
static const GUID kMfSamiService = {
    0x49a89ae7u, 0xb4d9u, 0x4ef2u,
    { 0xaau, 0x5cu, 0xf6u, 0x5au, 0x3eu, 0x05u, 0xaeu, 0x4eu }
};
static const GUID kMfMediaTypeSami = {
    0xe69669a0u, 0x3dcdu, 0x40cbu,
    { 0x9eu, 0x2eu, 0x37u, 0x08u, 0x38u, 0x7cu, 0x06u, 0x16u }
};
static const GUID kMfMtMajorType = {
    0x48eba18eu, 0xf8c9u, 0x4687u,
    { 0xbfu, 0x11u, 0x0au, 0x74u, 0xc9u, 0xf9u, 0x6au, 0x8fu }
};
static const GUID kMfMtAllSamplesIndep = {
    0xc9173739u, 0x5e56u, 0x461cu,
    { 0xb7u, 0x13u, 0x46u, 0xfbu, 0x99u, 0x5cu, 0xb9u, 0x5fu }
};
static const GUID kMfPdDuration = {
    0x6c990d33u, 0xbb8eu, 0x477au,
    { 0x85u, 0x98u, 0x0du, 0x5du, 0x96u, 0xfcu, 0xd8u, 0x8au }
};
static const GUID kMfPdSamiStyleList = {
    0xe0b73c7fu, 0x486du, 0x484eu,
    { 0x98u, 0x72u, 0x4du, 0xe5u, 0x19u, 0x2au, 0x7bu, 0xf8u }
};
static const GUID kMfSdLanguage = {
    0x00af2180u, 0xbdc2u, 0x423cu,
    { 0xabu, 0xcau, 0xf5u, 0x03u, 0x59u, 0x3bu, 0xc1u, 0x21u }
};
static const GUID kMfSdSamiLanguage = {
    0x36fcb98au, 0x6cd0u, 0x44cbu,
    { 0xacu, 0xb9u, 0xa8u, 0xf5u, 0x60u, 0x0du, 0xd0u, 0xbbu }
};
static const GUID kUnknownService = {
    0x11223344u, 0x5566u, 0x7788u,
    { 0x99u, 0xaau, 0xbbu, 0xccu, 0xddu, 0xeeu, 0xffu, 0x00u }
};

typedef struct UnkVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
} UnkVtbl;
typedef struct UnkObj { const UnkVtbl *lpVtbl; } UnkObj;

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
typedef struct ByteStreamHandlerObj { const ByteStreamHandlerVtbl *lpVtbl; } ByteStreamHandlerObj;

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
} ByteStreamVtbl;
typedef struct ByteStreamObj { const ByteStreamVtbl *lpVtbl; } ByteStreamObj;

typedef struct AsyncCallbackVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetParameters)(void *, DWORD *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *Invoke)(void *, void *);
} AsyncCallbackVtbl;

typedef struct GetServiceVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetService)(void *, const GUID *, const GUID *, void **);
} GetServiceVtbl;
typedef struct GetServiceObj { const GetServiceVtbl *lpVtbl; } GetServiceObj;

typedef struct SamiStyleVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetStyleCount)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetStyles)(void *, void *);
    HRESULT (STDMETHODCALLTYPE *SetSelectedStyle)(void *, LPCWSTR);
    HRESULT (STDMETHODCALLTYPE *GetSelectedStyle)(void *, LPWSTR *);
} SamiStyleVtbl;
typedef struct SamiStyleObj { const SamiStyleVtbl *lpVtbl; } SamiStyleObj;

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
typedef struct MediaSourceObj { const MediaSourceVtbl *lpVtbl; } MediaSourceObj;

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
typedef struct MediaStreamObj { const MediaStreamVtbl *lpVtbl; } MediaStreamObj;

// Raw Win64 24-byte PROPVARIANT layout.
typedef struct RawPropVariant {
    uint16_t vt;
    uint16_t r1;
    uint16_t r2;
    uint16_t r3;
    uint64_t v1;
    uint64_t v2;
} RawPropVariant;

typedef struct CaptureCb {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    HANDLE event;
    void *result;
} CaptureCb;

static HRESULT STDMETHODCALLTYPE cap_qi(void *self, const GUID *riid, void **ppv) {
    CaptureCb *cb = (CaptureCb *)self;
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
static ULONG STDMETHODCALLTYPE cap_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((CaptureCb *)self)->refs);
}
static ULONG STDMETHODCALLTYPE cap_release(void *self) {
    return (ULONG)InterlockedDecrement(&((CaptureCb *)self)->refs);
}
static HRESULT STDMETHODCALLTYPE cap_params(void *self, DWORD *f, DWORD *q) {
    (void)self;
    if (f) *f = 0u;
    if (q) *q = 0u;
    return HR_OK;
}
static HRESULT STDMETHODCALLTYPE cap_invoke(void *self, void *pResult) {
    CaptureCb *cb = (CaptureCb *)self;
    if (pResult) {
        ((UnkObj *)pResult)->lpVtbl->AddRef(pResult);
    }
    cb->result = pResult;
    SetEvent(cb->event);
    return HR_OK;
}
static const AsyncCallbackVtbl g_cap_vtbl = {
    cap_qi, cap_addref, cap_release, cap_params, cap_invoke
};

// Helper to invoke arbitrary COM vtable slot on Win64.
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot1_U32)(void *, uint32_t *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot1_I64)(void *, int64_t *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot1_Ptr)(void *, void **);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot2_GuidU32)(void *, const GUID *, uint32_t *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot2_GuidU64)(void *, const GUID *, uint64_t *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot2_GuidGuid)(void *, const GUID *, GUID *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot2_U32Ptr)(void *, uint32_t, void **);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot3_PdGet)(void *, uint32_t, BOOL *, void **);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot3_GuidStr)(void *, const GUID *, WCHAR *, uint32_t, uint32_t *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot3_GuidBlob)(void *, const GUID *, uint8_t *, uint32_t, uint32_t *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot3_Lock)(void *, BYTE **, DWORD *, DWORD *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot0)(void *);

static void *vtable_slot(void *obj, size_t slot) {
    void **vt = *(void ***)obj;
    return vt[slot];
}

static int write_local_file(const WCHAR *path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0u, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0u;
    BOOL ok = WriteFile(h, data, len, &written, NULL);
    CloseHandle(h);
    return ok && written == len;
}

static HRESULT run_resolve_sync(
    ByteStreamHandlerObj *handler,
    void *bs,
    LPCWSTR url,
    CaptureCb *cb,
    DWORD *out_type,
    void **out_obj
) {
    ResetEvent(cb->event);
    cb->result = NULL;
    void *cookie = NULL;
    HRESULT hr = handler->lpVtbl->BeginCreateObject(
        handler, bs, url, MF_RESOLUTION_MEDIASOURCE_VAL, NULL, &cookie, cb, NULL);
    if (hr != HR_OK) return hr;
    if (cookie) {
        ((UnkObj *)cookie)->lpVtbl->Release(cookie);
    }
    if (WaitForSingleObject(cb->event, 5000u) != WAIT_OBJECT_0 || !cb->result) {
        return HR_UNEXPECTED;
    }
    void *res = cb->result;
    cb->result = NULL;
    hr = handler->lpVtbl->EndCreateObject(handler, res, out_type, out_obj);
    ((UnkObj *)res)->lpVtbl->Release(res);
    return hr;
}

int main(void) {
    // Probe candidate export first.
    HMODULE mf = LoadLibraryW(L"mf.dll");
    HMODULE mfplat = LoadLibraryW(L"mfplat.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(mf != NULL && mfplat != NULL && ole32 != NULL);

    PFN_MFCreateSAMIByteStreamPlugin pMFCreateSAMIByteStreamPlugin =
        (PFN_MFCreateSAMIByteStreamPlugin)(void *)GetProcAddress(
            mf, "MFCreateSAMIByteStreamPlugin");
    CHECK(pMFCreateSAMIByteStreamPlugin != NULL);

    PFN_MFStartup pMFStartup = (PFN_MFStartup)(void *)GetProcAddress(mfplat, "MFStartup");
    PFN_MFShutdown pMFShutdown = (PFN_MFShutdown)(void *)GetProcAddress(mfplat, "MFShutdown");
    PFN_MFCreateFile pMFCreateFile =
        (PFN_MFCreateFile)(void *)GetProcAddress(mfplat, "MFCreateFile");
    PFN_CoTaskMemFree pCoTaskMemFree =
        (PFN_CoTaskMemFree)(void *)GetProcAddress(ole32, "CoTaskMemFree");
    PFN_PropVariantClear pPropVariantClear =
        (PFN_PropVariantClear)(void *)GetProcAddress(ole32, "PropVariantClear");
    CHECK(pMFStartup != NULL && pMFShutdown != NULL && pMFCreateFile != NULL);
    CHECK(pCoTaskMemFree != NULL && pPropVariantClear != NULL);

    CHECK(pMFStartup(MF_VERSION_VAL, 0u) == HR_OK);

    // Guard-page & read-only fixtures (0x4000 stride).
    uint8_t *pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    uint8_t *noaccess = pair + PAGE_STRIDE;
    uint8_t *straddle4 = pair + PAGE_STRIDE - 4u;

    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    memset(ro_page, 0x5A, 64u);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // 1. Factory null / bad-memory / interface / unaligned / aliasing checks.
    CHECK(pMFCreateSAMIByteStreamPlugin(&kIidMfByteStreamHandler, NULL) == HR_POINTER);
    CHECK(pMFCreateSAMIByteStreamPlugin(&kIidMfByteStreamHandler, (void **)noaccess) == HR_POINTER);
    CHECK(pMFCreateSAMIByteStreamPlugin(&kIidMfByteStreamHandler, (void **)straddle4) == HR_POINTER);
    CHECK(pMFCreateSAMIByteStreamPlugin(&kIidMfByteStreamHandler, (void **)ro_page) == HR_POINTER);

    void *tmp_out = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateSAMIByteStreamPlugin(NULL, &tmp_out) == HR_POINTER);
    CHECK(tmp_out == NULL);

    tmp_out = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateSAMIByteStreamPlugin((const GUID *)noaccess, &tmp_out) == HR_POINTER);
    CHECK(tmp_out == NULL);

    tmp_out = (void *)(uintptr_t)0x1234u;
    CHECK(pMFCreateSAMIByteStreamPlugin(&kIidMfMediaSource, &tmp_out) == HR_NOINTERFACE);
    CHECK(tmp_out == NULL);

    // Unaligned IID and unaligned output pointer with sentinel guard bytes.
    uint8_t unaligned_iid_buf[18];
    memset(unaligned_iid_buf, 0xAA, sizeof(unaligned_iid_buf));
    memcpy(unaligned_iid_buf + 1, &kIidMfByteStreamHandler, sizeof(GUID));
    uint8_t unaligned_out_buf[10];
    memset(unaligned_out_buf, 0x55, sizeof(unaligned_out_buf));
    CHECK(pMFCreateSAMIByteStreamPlugin(
        (const GUID *)(unaligned_iid_buf + 1),
        (void **)(unaligned_out_buf + 1)) == HR_OK);
    CHECK(unaligned_out_buf[0] == 0x55 && unaligned_out_buf[9] == 0x55);
    void *plugin_raw = NULL;
    memcpy(&plugin_raw, unaligned_out_buf + 1, sizeof(plugin_raw));
    CHECK(plugin_raw != NULL);
    ByteStreamHandlerObj *plugin = (ByteStreamHandlerObj *)plugin_raw;

    // Aliasing riid == ppvHandler succeeds cleanly.
    uint8_t alias_buf[sizeof(GUID)];
    memcpy(alias_buf, &kIidMfByteStreamHandler, sizeof(GUID));
    CHECK(pMFCreateSAMIByteStreamPlugin(
        (const GUID *)alias_buf, (void **)alias_buf) == HR_OK);
    void *plugin2_raw = NULL;
    memcpy(&plugin2_raw, alias_buf, sizeof(plugin2_raw));
    CHECK(plugin2_raw != NULL && plugin2_raw != plugin_raw);
    ByteStreamHandlerObj *plugin2 = (ByteStreamHandlerObj *)plugin2_raw;

    // QueryInterface & GetMaxNumberOfBytesRequiredForResolution (== 6).
    void *qi_unk = NULL;
    CHECK(plugin->lpVtbl->QueryInterface(plugin, &kIidUnknown, &qi_unk) == HR_OK);
    CHECK(qi_unk == plugin_raw);
    ((UnkObj *)qi_unk)->lpVtbl->Release(qi_unk);
    CHECK(plugin->lpVtbl->QueryInterface(plugin, &kIidMfMediaSource, &qi_unk) == HR_NOINTERFACE);
    CHECK(qi_unk == NULL);

    CHECK(plugin->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(plugin, NULL) == HR_POINTER);
    CHECK(plugin->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(
        plugin, (uint64_t *)ro_page) == HR_POINTER);
    uint8_t max_buf[10];
    memset(max_buf, 0xEE, sizeof(max_buf));
    CHECK(plugin->lpVtbl->GetMaxNumberOfBytesRequiredForResolution(
        plugin, (uint64_t *)(max_buf + 1)) == HR_OK);
    CHECK(max_buf[0] == 0xEE && max_buf[9] == 0xEE);
    uint64_t max_bytes = 0u;
    memcpy(&max_bytes, max_buf + 1, sizeof(max_bytes));
    CHECK(max_bytes == 6u);

    // 2. Local fixture directory & SAMI files.
    WCHAR temp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0u && tlen < MAX_PATH - 96u);
    WCHAR work_dir[MAX_PATH];
    swprintf(
        work_dir, MAX_PATH, L"%lsaudio150_%lu_%lu",
        temp_root, (unsigned long)GetCurrentProcessId(), (unsigned long)GetTickCount());
    CHECK(CreateDirectoryW(work_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);

    WCHAR sami_path[MAX_PATH];
    WCHAR short_path[MAX_PATH];
    WCHAR bad_path[MAX_PATH];
    swprintf(sami_path, MAX_PATH, L"%ls\\captions.smi", work_dir);
    swprintf(short_path, MAX_PATH, L"%ls\\short.smi", work_dir);
    swprintf(bad_path, MAX_PATH, L"%ls\\not_sami.bin", work_dir);

    const char kSamiDoc[] =
        "<SAMI>\r\n"
        "<HEAD>\r\n"
        "<TITLE>Win64 SAMI Probe</TITLE>\r\n"
        "<STYLE TYPE=\"text/css\">\r\n"
        "<!--\r\n"
        "P { font-size: 12pt; }\r\n"
        ".ENUSCC { Name: English; lang: en-US; SAMIType: CC; }\r\n"
        ".FRFRCC { Name: French; lang: fr-FR; SAMIType: CC; }\r\n"
        "#STD { Name: Standard; color: white; }\r\n"
        "#BIG { Name: LargePrint; font-size: 24pt; }\r\n"
        "#Source { color: yellow; }\r\n"
        "-->\r\n"
        "</STYLE>\r\n"
        "</HEAD>\r\n"
        "<BODY>\r\n"
        "<SYNC Start=1000><P Class=ENUSCC ID=Source>Host</P><P Class=ENUSCC>Hello world</P><P Class=FRFRCC>Bonjour</P></SYNC>\r\n"
        "<SYNC Start=3500><P Class=ENUSCC>Second line</P><P Class=FRFRCC>Deuxieme ligne</P></SYNC>\r\n"
        "<SYNC Start=6000><P Class=ENUSCC>&nbsp;</P></SYNC>\r\n"
        "</BODY>\r\n"
        "</SAMI>\r\n";
    CHECK(write_local_file(sami_path, kSamiDoc, (DWORD)(sizeof(kSamiDoc) - 1u)));
    CHECK(write_local_file(short_path, "<SAM", 4u));
    CHECK(write_local_file(bad_path, "RIFF0000WAVE", 12u));

    void *bs_raw = NULL;
    void *bs_short = NULL;
    void *bs_bad = NULL;
    CHECK(pMFCreateFile(MF_ACCESSMODE_READ_VAL, MF_OPENMODE_FAIL_VAL, 0u, sami_path, &bs_raw) == HR_OK);
    CHECK(pMFCreateFile(MF_ACCESSMODE_READ_VAL, MF_OPENMODE_FAIL_VAL, 0u, short_path, &bs_short) == HR_OK);
    CHECK(pMFCreateFile(MF_ACCESSMODE_READ_VAL, MF_OPENMODE_FAIL_VAL, 0u, bad_path, &bs_bad) == HR_OK);
    CHECK(bs_raw != NULL && bs_short != NULL && bs_bad != NULL);

    CaptureCb cb;
    cb.lpVtbl = &g_cap_vtbl;
    cb.refs = 1;
    cb.event = CreateEventW(NULL, TRUE, FALSE, NULL);
    cb.result = NULL;
    CHECK(cb.event != NULL);

    // 3. BeginCreateObject parameter, flag, network-exclusion, and hostile-callback checks.
    CHECK(plugin->lpVtbl->BeginCreateObject(
        plugin, NULL, NULL, MF_RESOLUTION_MEDIASOURCE_VAL, NULL, NULL, &cb, NULL) == HR_POINTER);
    CHECK(plugin->lpVtbl->BeginCreateObject(
        plugin, bs_raw, NULL, MF_RESOLUTION_MEDIASOURCE_VAL, NULL, NULL, NULL, NULL) == HR_POINTER);
    CHECK(plugin->lpVtbl->BeginCreateObject(
        plugin, bs_raw, NULL, MF_RESOLUTION_BYTESTREAM_VAL, NULL, NULL, &cb, NULL) == HR_INVALIDARG);
    CHECK(plugin->lpVtbl->BeginCreateObject(
        plugin, bs_raw, NULL,
        MF_RESOLUTION_MEDIASOURCE_VAL | MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cb, NULL) == HR_MF_MUTUALLY_EXCLUSIVE);
    CHECK(plugin->lpVtbl->BeginCreateObject(
        plugin, bs_raw, L"http://remote.invalid/sub.smi",
        MF_RESOLUTION_MEDIASOURCE_VAL, NULL, NULL, &cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);
    CHECK(plugin->lpVtbl->BeginCreateObject(
        plugin, bs_raw, L"\\\\server\\share\\sub.smi",
        MF_RESOLUTION_MEDIASOURCE_VAL, NULL, NULL, &cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);
    CHECK(plugin->lpVtbl->BeginCreateObject(
        plugin, bs_raw, L"file://remote.invalid/sub.smi",
        MF_RESOLUTION_MEDIASOURCE_VAL, NULL, NULL, &cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);

    // Non-executable callback vtable must be rejected without executing data.
    void *bad_vtbl[5] = { ro_page, ro_page, ro_page, ro_page, ro_page };
    struct { void **lpVtbl; } bad_cb = { bad_vtbl };
    CHECK(plugin->lpVtbl->BeginCreateObject(
        plugin, bs_raw, NULL, MF_RESOLUTION_MEDIASOURCE_VAL, NULL, NULL, &bad_cb, NULL) == HR_POINTER);
    CHECK(plugin->lpVtbl->BeginCreateObject(
        plugin, bs_raw, NULL, MF_RESOLUTION_MEDIASOURCE_VAL, NULL, NULL, plugin, NULL) == HR_INVALIDARG);
    CHECK(plugin->lpVtbl->CancelObjectCreation(plugin, NULL) == HR_POINTER);

    // Short / invalid magic byte streams return exact retail MF error codes.
    DWORD bad_type = 99u;
    void *bad_obj = (void *)(uintptr_t)0x9999u;
    CHECK(run_resolve_sync(plugin, bs_short, NULL, &cb, &bad_type, &bad_obj)
        == HR_MF_CANNOT_PARSE_BYTESTREAM);
    CHECK(bad_type == MF_OBJECT_INVALID_VAL && bad_obj == NULL);

    bad_type = 99u;
    bad_obj = (void *)(uintptr_t)0x9999u;
    CHECK(run_resolve_sync(plugin, bs_bad, NULL, &cb, &bad_type, &bad_obj)
        == HR_MF_INVALID_FILE_FORMAT);
    CHECK(bad_type == MF_OBJECT_INVALID_VAL && bad_obj == NULL);

    // 4. Positive resolution + cursor preservation + cross-instance EndCreateObject/Cancel rejection.
    ByteStreamObj *bs_obj = (ByteStreamObj *)bs_raw;
    CHECK(bs_obj->lpVtbl->SetCurrentPosition(bs_obj, 7u) == HR_OK);

    ResetEvent(cb.event);
    cb.result = NULL;
    void *cookie = NULL;
    CHECK(plugin->lpVtbl->BeginCreateObject(
        plugin, bs_raw, sami_path, MF_RESOLUTION_MEDIASOURCE_VAL, NULL, &cookie, &cb, NULL) == HR_OK);
    CHECK(cookie != NULL);
    CHECK(WaitForSingleObject(cb.event, 5000u) == WAIT_OBJECT_0 && cb.result != NULL);
    void *res = cb.result;
    cb.result = NULL;

    // Stream position must be restored to 7.
    uint64_t saved_pos = 0u;
    CHECK(bs_obj->lpVtbl->GetCurrentPosition(bs_obj, &saved_pos) == HR_OK);
    CHECK(saved_pos == 7u);

    // Cross-instance CancelObjectCreation and EndCreateObject fail with E_UNEXPECTED.
    CHECK(plugin2->lpVtbl->CancelObjectCreation(plugin2, cookie) == HR_UNEXPECTED);
    DWORD x_type = 99u;
    void *x_obj = (void *)(uintptr_t)0x4444u;
    CHECK(plugin2->lpVtbl->EndCreateObject(plugin2, res, &x_type, &x_obj) == HR_UNEXPECTED);
    CHECK(x_type == MF_OBJECT_INVALID_VAL && x_obj == NULL);

    // Overlapping outputs in EndCreateObject rejected with E_INVALIDARG.
    uint8_t overlap_buf[16];
    CHECK(plugin->lpVtbl->EndCreateObject(
        plugin, res, (DWORD *)overlap_buf, (void **)(overlap_buf + 2)) == HR_INVALIDARG);

    // Valid EndCreateObject succeeds once; second call fails with E_UNEXPECTED.
    DWORD obj_type = 99u;
    void *src_raw = NULL;
    CHECK(plugin->lpVtbl->EndCreateObject(plugin, res, &obj_type, &src_raw) == HR_OK);
    CHECK(obj_type == MF_OBJECT_MEDIASOURCE_VAL && src_raw != NULL);
    CHECK(plugin->lpVtbl->EndCreateObject(plugin, res, &x_type, &x_obj) == HR_UNEXPECTED);

    ((UnkObj *)cookie)->lpVtbl->Release(cookie);
    ((UnkObj *)res)->lpVtbl->Release(res);

    MediaSourceObj *source = (MediaSourceObj *)src_raw;

    // 5. IMFGetService + IMFSAMIStyle + COM identity verification.
    void *svc_raw = NULL;
    CHECK(source->lpVtbl->QueryInterface(source, &kIidMfGetService, &svc_raw) == HR_OK);
    CHECK(svc_raw != NULL);
    GetServiceObj *get_svc = (GetServiceObj *)svc_raw;

    void *bad_svc_out = (void *)(uintptr_t)0x3333u;
    CHECK(get_svc->lpVtbl->GetService(
        get_svc, &kUnknownService, &kIidMfSamiStyle, &bad_svc_out) == HR_MF_UNSUPPORTED_SERVICE);
    CHECK(bad_svc_out == NULL);
    CHECK(get_svc->lpVtbl->GetService(
        get_svc, &kMfSamiService, &kIidMfMediaSource, &bad_svc_out) == HR_NOINTERFACE);
    CHECK(bad_svc_out == NULL);

    void *style_raw = NULL;
    CHECK(get_svc->lpVtbl->GetService(
        get_svc, &kMfSamiService, &kIidMfSamiStyle, &style_raw) == HR_OK);
    CHECK(style_raw != NULL);
    SamiStyleObj *sami_style = (SamiStyleObj *)style_raw;

    // Canonical IUnknown identity check across all three interfaces.
    void *unk_from_style = NULL;
    CHECK(sami_style->lpVtbl->QueryInterface(sami_style, &kIidUnknown, &unk_from_style) == HR_OK);
    CHECK(unk_from_style == src_raw);
    ((UnkObj *)unk_from_style)->lpVtbl->Release(unk_from_style);

    DWORD style_count = 0u;
    CHECK(sami_style->lpVtbl->GetStyleCount(sami_style, NULL) == HR_POINTER);
    CHECK(sami_style->lpVtbl->GetStyleCount(sami_style, &style_count) == HR_OK);
    CHECK(style_count == 2u);

    RawPropVariant pv_styles;
    memset(&pv_styles, 0, sizeof(pv_styles));
    CHECK(sami_style->lpVtbl->GetStyles(sami_style, &pv_styles) == HR_OK);
    CHECK(pv_styles.vt == 0x101Fu); // VT_VECTOR | VT_LPWSTR
    CHECK((uint32_t)(pv_styles.v1 & 0xFFFFFFFFu) == 2u);
    LPWSTR *style_arr = (LPWSTR *)(uintptr_t)pv_styles.v2;
    CHECK(style_arr != NULL);
    CHECK(wcscmp(style_arr[0], L"Standard") == 0);
    CHECK(wcscmp(style_arr[1], L"LargePrint") == 0);
    CHECK(pPropVariantClear(&pv_styles) == HR_OK);

    LPWSTR cur_style = NULL;
    CHECK(sami_style->lpVtbl->GetSelectedStyle(sami_style, &cur_style) == HR_OK);
    CHECK(cur_style != NULL && wcscmp(cur_style, L"Standard") == 0);
    pCoTaskMemFree(cur_style);

    CHECK(sami_style->lpVtbl->SetSelectedStyle(sami_style, NULL) == HR_POINTER);
    CHECK(sami_style->lpVtbl->SetSelectedStyle(sami_style, L"LargePrint") == HR_OK);
    cur_style = NULL;
    CHECK(sami_style->lpVtbl->GetSelectedStyle(sami_style, &cur_style) == HR_OK);
    CHECK(cur_style != NULL && wcscmp(cur_style, L"LargePrint") == 0);
    pCoTaskMemFree(cur_style);

    // 6. Characteristics, Presentation Descriptor, Stream Descriptors & Media Types.
    DWORD chars = 0u;
    CHECK(source->lpVtbl->GetCharacteristics(source, &chars) == HR_OK);
    CHECK((chars & 0x6u) == 0x6u); // CAN_SEEK | CAN_PAUSE

    void *pd = NULL;
    CHECK(source->lpVtbl->CreatePresentationDescriptor(source, &pd) == HR_OK);
    CHECK(pd != NULL);

    uint32_t sd_count = 0u;
    CHECK(((PFN_Slot1_U32)vtable_slot(pd, 33))(pd, &sd_count) == HR_OK);
    CHECK(sd_count == 2u);

    uint64_t pd_dur = 0u;
    CHECK(((PFN_Slot2_GuidU64)vtable_slot(pd, 8))(pd, &kMfPdDuration, &pd_dur) == HR_OK);
    CHECK(pd_dur == 60000000ULL);

    uint32_t blob_sz = 0u;
    CHECK(((PFN_Slot2_GuidU32)vtable_slot(pd, 14))(pd, &kMfPdSamiStyleList, &blob_sz) == HR_OK);
    CHECK(blob_sz >= 4u && blob_sz <= 256u);
    uint8_t blob_buf[256];
    uint32_t blob_got = 0u;
    CHECK(((PFN_Slot3_GuidBlob)vtable_slot(pd, 15))(
        pd, &kMfPdSamiStyleList, blob_buf, sizeof(blob_buf), &blob_got) == HR_OK);
    uint32_t blob_cnt = 0u;
    memcpy(&blob_cnt, blob_buf, 4u);
    CHECK(blob_cnt == 2u);

    BOOL sel0 = FALSE, sel1 = TRUE;
    void *sd0 = NULL;
    void *sd1 = NULL;
    CHECK(((PFN_Slot3_PdGet)vtable_slot(pd, 34))(pd, 0u, &sel0, &sd0) == HR_OK);
    CHECK(((PFN_Slot3_PdGet)vtable_slot(pd, 34))(pd, 1u, &sel1, &sd1) == HR_OK);
    CHECK(sel0 == TRUE && sel1 == FALSE && sd0 != NULL && sd1 != NULL);

    WCHAR lang_buf[64];
    uint32_t lang_len = 0u;
    CHECK(((PFN_Slot3_GuidStr)vtable_slot(sd0, 12))(
        sd0, &kMfSdLanguage, lang_buf, 64u, &lang_len) == HR_OK);
    CHECK(wcscmp(lang_buf, L"en-US") == 0);
    CHECK(((PFN_Slot3_GuidStr)vtable_slot(sd0, 12))(
        sd0, &kMfSdSamiLanguage, lang_buf, 64u, &lang_len) == HR_OK);
    CHECK(wcscmp(lang_buf, L"English") == 0);

    CHECK(((PFN_Slot3_GuidStr)vtable_slot(sd1, 12))(
        sd1, &kMfSdLanguage, lang_buf, 64u, &lang_len) == HR_OK);
    CHECK(wcscmp(lang_buf, L"fr-FR") == 0);

    void *mth0 = NULL;
    CHECK(((PFN_Slot1_Ptr)vtable_slot(sd0, 34))(sd0, &mth0) == HR_OK);
    void *mt0 = NULL;
    CHECK(((PFN_Slot1_Ptr)vtable_slot(mth0, 7))(mth0, &mt0) == HR_OK);
    GUID major = kGuidNull;
    CHECK(((PFN_Slot2_GuidGuid)vtable_slot(mt0, 10))(mt0, &kMfMtMajorType, &major) == HR_OK);
    CHECK(memcmp(&major, &kMfMediaTypeSami, sizeof(GUID)) == 0);
    uint32_t indep = 0u;
    CHECK(((PFN_Slot2_GuidU32)vtable_slot(mt0, 7))(mt0, &kMfMtAllSamplesIndep, &indep) == HR_OK);
    CHECK(indep == 1u);
    ((UnkObj *)mt0)->lpVtbl->Release(mt0);
    ((UnkObj *)mth0)->lpVtbl->Release(mth0);
    ((UnkObj *)sd0)->lpVtbl->Release(sd0);
    ((UnkObj *)sd1)->lpVtbl->Release(sd1);

    // 7. Start -> stream event -> RequestSample -> verify payload & timestamps -> Seek -> Shutdown.
    RawPropVariant pv_empty;
    memset(&pv_empty, 0, sizeof(pv_empty));
    CHECK(source->lpVtbl->Start(source, pd, &kGuidNull, &pv_empty) == HR_OK);

    void *ev_new = NULL;
    CHECK(source->lpVtbl->GetEvent(source, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_new) == HR_OK);
    uint32_t met = 0u;
    CHECK(((PFN_Slot1_U32)vtable_slot(ev_new, 33))(ev_new, &met) == HR_OK);
    CHECK(met == ME_NEW_STREAM_VAL);

    RawPropVariant pv_stream;
    memset(&pv_stream, 0, sizeof(pv_stream));
    CHECK(((PFN_Slot1_Ptr)vtable_slot(ev_new, 36))(ev_new, (void **)&pv_stream) == HR_OK);
    MediaStreamObj *stream0 = (MediaStreamObj *)(uintptr_t)pv_stream.v1;
    CHECK(stream0 != NULL);
    stream0->lpVtbl->AddRef(stream0);
    CHECK(pPropVariantClear(&pv_stream) == HR_OK);
    ((UnkObj *)ev_new)->lpVtbl->Release(ev_new);

    // Verify stream->GetMediaSource returns canonical source identity.
    void *parent_src = NULL;
    CHECK(stream0->lpVtbl->GetMediaSource(stream0, &parent_src) == HR_OK);
    CHECK(parent_src == src_raw);
    ((UnkObj *)parent_src)->lpVtbl->Release(parent_src);

    void *ev_src_started = NULL;
    CHECK(source->lpVtbl->GetEvent(source, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_src_started) == HR_OK);
    CHECK(((PFN_Slot1_U32)vtable_slot(ev_src_started, 33))(ev_src_started, &met) == HR_OK);
    CHECK(met == ME_SOURCE_STARTED_VAL);
    ((UnkObj *)ev_src_started)->lpVtbl->Release(ev_src_started);

    void *ev_ss = NULL;
    CHECK(stream0->lpVtbl->GetEvent(stream0, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_ss) == HR_OK);
    CHECK(((PFN_Slot1_U32)vtable_slot(ev_ss, 33))(ev_ss, &met) == HR_OK);
    CHECK(met == ME_STREAM_STARTED_VAL);
    ((UnkObj *)ev_ss)->lpVtbl->Release(ev_ss);

    // Request first caption sample (with LargePrint style active).
    CHECK(stream0->lpVtbl->RequestSample(stream0, NULL) == HR_OK);
    void *ev_sample = NULL;
    CHECK(stream0->lpVtbl->GetEvent(stream0, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_sample) == HR_OK);
    CHECK(((PFN_Slot1_U32)vtable_slot(ev_sample, 33))(ev_sample, &met) == HR_OK);
    CHECK(met == ME_MEDIA_SAMPLE_VAL);

    RawPropVariant pv_sample;
    memset(&pv_sample, 0, sizeof(pv_sample));
    CHECK(((PFN_Slot1_Ptr)vtable_slot(ev_sample, 36))(ev_sample, (void **)&pv_sample) == HR_OK);
    void *sample1 = (void *)(uintptr_t)pv_sample.v1;
    CHECK(sample1 != NULL);
    ((UnkObj *)sample1)->lpVtbl->AddRef(sample1);
    CHECK(pPropVariantClear(&pv_sample) == HR_OK);
    ((UnkObj *)ev_sample)->lpVtbl->Release(ev_sample);

    int64_t stime = 0, sdur = 0;
    CHECK(((PFN_Slot1_I64)vtable_slot(sample1, 35))(sample1, &stime) == HR_OK);
    CHECK(((PFN_Slot1_I64)vtable_slot(sample1, 37))(sample1, &sdur) == HR_OK);
    CHECK(stime == 10000000LL && sdur == 25000000LL);

    void *buf1 = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vtable_slot(sample1, 40))(sample1, 0u, &buf1) == HR_OK);
    BYTE *data1 = NULL;
    DWORD cur1 = 0u;
    CHECK(((PFN_Slot3_Lock)vtable_slot(buf1, 3))(buf1, &data1, NULL, &cur1) == HR_OK);
    CHECK(data1 != NULL && cur1 > 1u && data1[cur1 - 1u] == 0u);
    CHECK(strstr((const char *)data1, "Host") != NULL);
    CHECK(strstr((const char *)data1, "Hello world") != NULL);
    CHECK(strstr((const char *)data1, "font-size: 24pt;") != NULL);
    CHECK(((PFN_Slot0)vtable_slot(buf1, 4))(buf1) == HR_OK);
    ((UnkObj *)buf1)->lpVtbl->Release(buf1);
    ((UnkObj *)sample1)->lpVtbl->Release(sample1);

    // Clear selected style, seek to 3500 ms, and verify updated sample.
    CHECK(sami_style->lpVtbl->SetSelectedStyle(sami_style, L"") == HR_OK);
    cur_style = NULL;
    CHECK(sami_style->lpVtbl->GetSelectedStyle(sami_style, &cur_style) == HR_OK);
    CHECK(cur_style != NULL && cur_style[0] == L'\0');
    pCoTaskMemFree(cur_style);

    RawPropVariant pv_seek;
    memset(&pv_seek, 0, sizeof(pv_seek));
    pv_seek.vt = 20u; // VT_I8
    pv_seek.v1 = 35000000ULL;
    CHECK(source->lpVtbl->Start(source, pd, &kGuidNull, &pv_seek) == HR_OK);

    void *ev_upd = NULL;
    CHECK(source->lpVtbl->GetEvent(source, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_upd) == HR_OK);
    CHECK(((PFN_Slot1_U32)vtable_slot(ev_upd, 33))(ev_upd, &met) == HR_OK);
    CHECK(met == ME_UPDATED_STREAM_VAL);
    ((UnkObj *)ev_upd)->lpVtbl->Release(ev_upd);

    void *ev_sk = NULL;
    CHECK(source->lpVtbl->GetEvent(source, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_sk) == HR_OK);
    CHECK(((PFN_Slot1_U32)vtable_slot(ev_sk, 33))(ev_sk, &met) == HR_OK);
    CHECK(met == ME_SOURCE_SEEKED_VAL);
    ((UnkObj *)ev_sk)->lpVtbl->Release(ev_sk);

    void *ev_ssk = NULL;
    CHECK(stream0->lpVtbl->GetEvent(stream0, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_ssk) == HR_OK);
    CHECK(((PFN_Slot1_U32)vtable_slot(ev_ssk, 33))(ev_ssk, &met) == HR_OK);
    CHECK(met == ME_STREAM_SEEKED_VAL);
    ((UnkObj *)ev_ssk)->lpVtbl->Release(ev_ssk);

    CHECK(stream0->lpVtbl->RequestSample(stream0, NULL) == HR_OK);
    void *ev_s2 = NULL;
    CHECK(stream0->lpVtbl->GetEvent(stream0, MF_EVENT_FLAG_NO_WAIT_VAL, &ev_s2) == HR_OK);
    memset(&pv_sample, 0, sizeof(pv_sample));
    CHECK(((PFN_Slot1_Ptr)vtable_slot(ev_s2, 36))(ev_s2, (void **)&pv_sample) == HR_OK);
    void *sample2 = (void *)(uintptr_t)pv_sample.v1;
    CHECK(sample2 != NULL);
    ((UnkObj *)sample2)->lpVtbl->AddRef(sample2);
    CHECK(pPropVariantClear(&pv_sample) == HR_OK);
    ((UnkObj *)ev_s2)->lpVtbl->Release(ev_s2);

    CHECK(((PFN_Slot1_I64)vtable_slot(sample2, 35))(sample2, &stime) == HR_OK);
    CHECK(stime == 35000000LL);
    void *buf2 = NULL;
    CHECK(((PFN_Slot2_U32Ptr)vtable_slot(sample2, 40))(sample2, 0u, &buf2) == HR_OK);
    BYTE *data2 = NULL;
    DWORD cur2 = 0u;
    CHECK(((PFN_Slot3_Lock)vtable_slot(buf2, 3))(buf2, &data2, NULL, &cur2) == HR_OK);
    CHECK(data2 != NULL && cur2 > 1u && data2[cur2 - 1u] == 0u);
    CHECK(strstr((const char *)data2, "Second line") != NULL);
    CHECK(strstr((const char *)data2, "font-size: 24pt;") == NULL);
    CHECK(((PFN_Slot0)vtable_slot(buf2, 4))(buf2) == HR_OK);
    ((UnkObj *)buf2)->lpVtbl->Release(buf2);
    ((UnkObj *)sample2)->lpVtbl->Release(sample2);

    // Pause, Stop, invalid Pause-when-stopped, and Shutdown.
    CHECK(source->lpVtbl->Pause(source) == HR_OK);
    CHECK(source->lpVtbl->Stop(source) == HR_OK);
    CHECK(source->lpVtbl->Pause(source) == HR_MF_INVALID_STATE_TRANS);
    CHECK(source->lpVtbl->Shutdown(source) == HR_OK);
    CHECK(source->lpVtbl->Shutdown(source) == HR_MF_SHUTDOWN);

    // Cleanup all COM references, temp fixtures, and platform.
    stream0->lpVtbl->Release(stream0);
    ((UnkObj *)pd)->lpVtbl->Release(pd);
    sami_style->lpVtbl->Release(sami_style);
    get_svc->lpVtbl->Release(get_svc);
    source->lpVtbl->Release(source);
    ((UnkObj *)bs_raw)->lpVtbl->Release(bs_raw);
    ((UnkObj *)bs_short)->lpVtbl->Release(bs_short);
    ((UnkObj *)bs_bad)->lpVtbl->Release(bs_bad);
    plugin->lpVtbl->Release(plugin);
    plugin2->lpVtbl->Release(plugin2);
    CloseHandle(cb.event);
    DeleteFileW(sami_path);
    DeleteFileW(short_path);
    DeleteFileW(bad_path);
    RemoveDirectoryW(work_dir);
    VirtualFree(pair, 0u, MEM_RELEASE);
    VirtualFree(ro_page, 0u, MEM_RELEASE);

    CHECK(pMFShutdown() == HR_OK);
    puts("PASS zero_audio150");
    return 0;
}
