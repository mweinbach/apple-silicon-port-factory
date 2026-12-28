// Dynamic Win64 guest test for verified historic Windows 7 SP1 x64 mfplat.dll exports:
//   MFSerializeEvent, MFDeserializeEvent, MFCreateGuid,
//   MFIsFeatureEnabled, MFStreamDescriptorProtectMediaType.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

typedef HRESULT (WINAPI *PfnMFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PfnMFShutdown)(void);
typedef HRESULT (WINAPI *PfnMFCreateGuid)(GUID *);
typedef BOOL    (WINAPI *PfnMFIsFeatureEnabled)(DWORD);
typedef HRESULT (WINAPI *PfnMFCreateMediaEvent)(DWORD, const GUID *, HRESULT, const void *, void **);
typedef HRESULT (WINAPI *PfnMFSerializeEvent)(void *, DWORD *, BYTE **);
typedef HRESULT (WINAPI *PfnMFDeserializeEvent)(const BYTE *, DWORD, void **);
typedef HRESULT (WINAPI *PfnMFCreateAttributes)(void **, UINT32);
typedef HRESULT (WINAPI *PfnMFCreateMediaType)(void **);
typedef HRESULT (WINAPI *PfnMFCreateStreamDescriptor)(DWORD, DWORD, void **, void **);
typedef HRESULT (WINAPI *PfnMFStreamDescriptorProtectMediaType)(void *, const GUID *);
typedef HRESULT (WINAPI *PfnMFUnwrapMediaType)(void *, void **);

typedef void *  (WINAPI *PfnCoTaskMemAlloc)(SIZE_T);
typedef void    (WINAPI *PfnCoTaskMemFree)(void *);
typedef HRESULT (WINAPI *PfnPropVariantClear)(void *);

#define HR_OK          ((HRESULT)0x00000000L)
#define HR_POINTER     ((HRESULT)0x80004003L)
#define HR_INVALIDARG  ((HRESULT)0x80070057L)

#define MF_VER_VISTA   0x00010070u
#define MF_VER_WIN7    0x00020070u

#define PV_EMPTY       0u
#define PV_UI4         19u
#define PV_UNKNOWN     13u
#define PV_LPWSTR      31u
#define PV_BLOB        65u
#define PV_CLSID       72u
#define PV_VEC_UI4     (0x1000u | 19u)

static const GUID kMF_MT_MAJOR_TYPE = {
    0x48eba18e, 0xf8c9, 0x4687, { 0xbf, 0x11, 0x0a, 0x74, 0xc9, 0xf9, 0x6a, 0x8f }
};
static const GUID kMF_MT_SUBTYPE = {
    0xf7e34c9a, 0x42e8, 0x4714, { 0xb7, 0x4b, 0xcb, 0x29, 0xd7, 0x2c, 0x35, 0xe5 }
};
static const GUID kMFMediaType_Video = {
    0x73646976, 0x0000, 0x0010, { 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71 }
};
static const GUID kMFMediaType_Protected = {
    0x7b4b6fe6, 0x9d04, 0x4494, { 0xbe, 0x14, 0x7e, 0x0b, 0xd0, 0x76, 0xc8, 0xe4 }
};
static const GUID kMFVideoFormat_NV12 = {
    0x3231564e, 0x0000, 0x0010, { 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71 }
};
static const GUID kMFAudioFormat_PCM = {
    0x00000001, 0x0000, 0x0010, { 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71 }
};
static const GUID kExtGuid = {
    0x12345678, 0x9abc, 0x4def, { 0x81, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef }
};
static const GUID kAttrKeyU32 = {
    0xa1a2a3a4, 0xb1b2, 0x4c1c, { 0x8d, 0x1d, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6 }
};
static const GUID kAttrKeyStr = {
    0xb1b2b3b4, 0xc1c2, 0x4d1d, { 0x8e, 0x1e, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6 }
};
static const GUID kProtSubtype = {
    0x99887766, 0x5544, 0x4321, { 0xab, 0xcd, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab }
};
static const GUID kZeroGuid = { 0, 0, 0, { 0, 0, 0, 0, 0, 0, 0, 0 } };

typedef struct RawPropVar {
    uint16_t vt;
    uint16_t r1;
    uint16_t r2;
    uint16_t r3;
    uint64_t a;
    uint64_t b;
} RawPropVar;

typedef struct MFAttributesVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    void   *GetItem;
    void   *GetItemType;
    void   *CompareItem;
    void   *Compare;
    HRESULT (STDMETHODCALLTYPE *GetUINT32)(void *, const GUID *, UINT32 *);
    void   *GetUINT64;
    void   *GetDouble;
    HRESULT (STDMETHODCALLTYPE *GetGUID)(void *, const GUID *, GUID *);
    void   *GetStringLength;
    HRESULT (STDMETHODCALLTYPE *GetString)(void *, const GUID *, LPWSTR, UINT32, UINT32 *);
    void   *GetAllocatedString;
    void   *GetBlobSize;
    void   *GetBlob;
    void   *GetAllocatedBlob;
    void   *GetUnknown;
    void   *SetItem;
    void   *DeleteItem;
    void   *DeleteAllItems;
    HRESULT (STDMETHODCALLTYPE *SetUINT32)(void *, const GUID *, UINT32);
    void   *SetUINT64;
    void   *SetDouble;
    HRESULT (STDMETHODCALLTYPE *SetGUID)(void *, const GUID *, const GUID *);
    HRESULT (STDMETHODCALLTYPE *SetString)(void *, const GUID *, LPCWSTR);
    void   *SetBlob;
    void   *SetUnknown;
    void   *LockStore;
    void   *UnlockStore;
    void   *GetCount;
    void   *GetItemByIndex;
    void   *CopyAllItems;
} MFAttributesVtbl;

typedef struct MFMediaEventVtbl {
    MFAttributesVtbl base;
    HRESULT (STDMETHODCALLTYPE *GetType)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetExtendedType)(void *, GUID *);
    HRESULT (STDMETHODCALLTYPE *GetStatus)(void *, HRESULT *);
    HRESULT (STDMETHODCALLTYPE *GetValue)(void *, RawPropVar *);
} MFMediaEventVtbl;

typedef struct MFStreamDescVtbl {
    MFAttributesVtbl base;
    HRESULT (STDMETHODCALLTYPE *GetStreamIdentifier)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetMediaTypeHandler)(void *, void **);
} MFStreamDescVtbl;

typedef struct MFMediaTypeHandlerVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    void   *IsMediaTypeSupported;
    HRESULT (STDMETHODCALLTYPE *GetMediaTypeCount)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetMediaTypeByIndex)(void *, DWORD, void **);
    void   *SetCurrentMediaType;
    void   *GetCurrentMediaType;
    HRESULT (STDMETHODCALLTYPE *GetMajorType)(void *, GUID *);
} MFMediaTypeHandlerVtbl;

typedef struct { const MFAttributesVtbl *lpVtbl; } AttrObj;
typedef struct { const MFMediaEventVtbl *lpVtbl; } EventObj;
typedef struct { const MFStreamDescVtbl *lpVtbl; } StreamDescObj;
typedef struct { const MFMediaTypeHandlerVtbl *lpVtbl; } MthObj;

static uint32_t rd_u32(const BYTE *p) {
    uint32_t v = 0;
    memcpy(&v, p, 4);
    return v;
}

static void wr_u32(BYTE *p, uint32_t v) {
    memcpy(p, &v, 4);
}

int main(void) {
    HMODULE mf  = LoadLibraryW(L"mfplat.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(mf && ole);
    CHECK(is_port_builtin(mf));

    PfnMFStartup mf_startup = (PfnMFStartup)(void *)GetProcAddress(mf, "MFStartup");
    PfnMFShutdown mf_shutdown = (PfnMFShutdown)(void *)GetProcAddress(mf, "MFShutdown");
    PfnMFCreateGuid mf_create_guid = (PfnMFCreateGuid)(void *)GetProcAddress(mf, "MFCreateGuid");
    PfnMFIsFeatureEnabled mf_feat = (PfnMFIsFeatureEnabled)(void *)GetProcAddress(mf, "MFIsFeatureEnabled");
    PfnMFCreateMediaEvent mf_create_ev = (PfnMFCreateMediaEvent)(void *)GetProcAddress(mf, "MFCreateMediaEvent");
    PfnMFSerializeEvent mf_ser_ev = (PfnMFSerializeEvent)(void *)GetProcAddress(mf, "MFSerializeEvent");
    PfnMFDeserializeEvent mf_deser_ev = (PfnMFDeserializeEvent)(void *)GetProcAddress(mf, "MFDeserializeEvent");
    PfnMFCreateAttributes mf_create_attrs = (PfnMFCreateAttributes)(void *)GetProcAddress(mf, "MFCreateAttributes");
    PfnMFCreateMediaType mf_create_mt = (PfnMFCreateMediaType)(void *)GetProcAddress(mf, "MFCreateMediaType");
    PfnMFCreateStreamDescriptor mf_create_sd = (PfnMFCreateStreamDescriptor)(void *)GetProcAddress(mf, "MFCreateStreamDescriptor");
    PfnMFStreamDescriptorProtectMediaType mf_protect_sd =
        (PfnMFStreamDescriptorProtectMediaType)(void *)GetProcAddress(mf, "MFStreamDescriptorProtectMediaType");
    PfnMFUnwrapMediaType mf_unwrap_mt = (PfnMFUnwrapMediaType)(void *)GetProcAddress(mf, "MFUnwrapMediaType");

    PfnCoTaskMemAlloc cotask_alloc = (PfnCoTaskMemAlloc)(void *)GetProcAddress(ole, "CoTaskMemAlloc");
    PfnCoTaskMemFree cotask_free = (PfnCoTaskMemFree)(void *)GetProcAddress(ole, "CoTaskMemFree");
    PfnPropVariantClear pv_clear = (PfnPropVariantClear)(void *)GetProcAddress(ole, "PropVariantClear");

    CHECK(mf_startup && mf_shutdown && mf_create_guid && mf_feat);
    CHECK(mf_create_ev && mf_ser_ev && mf_deser_ev && mf_create_attrs);
    CHECK(mf_create_mt && mf_create_sd && mf_protect_sd && mf_unwrap_mt);
    CHECK(cotask_alloc && cotask_free && pv_clear);

    // ------------------------------------------------------------------------
    // 1. MFCreateGuid: negative checks + unaligned positive checks
    // ------------------------------------------------------------------------
    CHECK(mf_create_guid(NULL) == HR_INVALIDARG);
    CHECK(mf_create_guid((GUID *)(uintptr_t)0x10) == HR_POINTER);

    BYTE raw_guids[34];
    memset(raw_guids, 0, sizeof(raw_guids));
    CHECK(mf_create_guid((GUID *)(raw_guids + 1)) == HR_OK);
    CHECK(mf_create_guid((GUID *)(raw_guids + 17)) == HR_OK);
    GUID g1, g2;
    memcpy(&g1, raw_guids + 1, sizeof(GUID));
    memcpy(&g2, raw_guids + 17, sizeof(GUID));
    CHECK(memcmp(&g1, &kZeroGuid, sizeof(GUID)) != 0);
    CHECK(memcmp(&g2, &kZeroGuid, sizeof(GUID)) != 0);
    CHECK(memcmp(&g1, &g2, sizeof(GUID)) != 0);
    CHECK((g1.Data3 & 0xF000u) == 0x4000u);
    CHECK((g1.Data4[0] & 0xC0u) == 0x80u);

    // ------------------------------------------------------------------------
    // 2. MFIsFeatureEnabled: pre-startup, Vista (1.x), Win7 (2.x), non-zero
    // ------------------------------------------------------------------------
    CHECK(mf_feat(0) == FALSE);
    CHECK(mf_feat(1) == TRUE);
    CHECK(mf_feat(0xFFFFFFFFu) == TRUE);

    CHECK(mf_startup(MF_VER_VISTA, 0) == HR_OK);
    CHECK(mf_feat(0) == FALSE);
    CHECK(mf_feat(1) == TRUE);
    CHECK(mf_shutdown() == HR_OK);

    CHECK(mf_startup(MF_VER_WIN7, 0) == HR_OK);
    CHECK(mf_feat(0) == TRUE);
    CHECK(mf_feat(42) == TRUE);

    // ------------------------------------------------------------------------
    // 3. MFSerializeEvent / MFDeserializeEvent: positive + negative checks
    // ------------------------------------------------------------------------
    {
        RawPropVar pv;
        memset(&pv, 0, sizeof(pv));
        pv.vt = PV_UI4;
        pv.a = 0x13572468u;

        void *ev_raw = NULL;
        CHECK(mf_create_ev(77u, &kExtGuid, (HRESULT)0x00000001L, &pv, &ev_raw) == HR_OK && ev_raw);
        EventObj *ev = (EventObj *)ev_raw;
        CHECK(ev->lpVtbl->base.SetUINT32(ev, &kAttrKeyU32, 0xCAFEBABEu) == HR_OK);
        CHECK(ev->lpVtbl->base.SetString(ev, &kAttrKeyStr, L"win7-event") == HR_OK);

        // Negative arg checks on MFSerializeEvent
        DWORD bad_cb = 123u;
        BYTE *bad_ptr = (BYTE *)(uintptr_t)1;
        CHECK(mf_ser_ev(NULL, &bad_cb, &bad_ptr) == HR_POINTER);
        CHECK(bad_cb == 0u && bad_ptr == NULL);
        CHECK(mf_ser_ev(ev, NULL, &bad_ptr) == HR_POINTER);
        CHECK(mf_ser_ev(ev, &bad_cb, NULL) == HR_POINTER);

        DWORD cb = 0;
        BYTE *wire = NULL;
        CHECK(mf_ser_ev(ev, &cb, &wire) == HR_OK && wire && cb >= 34u);

        // Verify exact Win7 CEventBinaryWriter 24-byte header
        CHECK(rd_u32(wire + 0) == 77u);
        CHECK(memcmp(wire + 4, &kExtGuid, 16) == 0);
        CHECK((HRESULT)rd_u32(wire + 20) == (HRESULT)0x00000001L);

        // Negative checks on MFDeserializeEvent
        void *out_bad = (void *)(uintptr_t)1;
        CHECK(mf_deser_ev(NULL, 16u, &out_bad) == HR_POINTER && out_bad == NULL);
        CHECK(mf_deser_ev(wire, 0u, &out_bad) == HR_INVALIDARG && out_bad == NULL);
        CHECK(mf_deser_ev(wire, 12u, &out_bad) == HR_INVALIDARG && out_bad == NULL);
        CHECK(mf_deser_ev(wire, cb - 1u, &out_bad) == HR_INVALIDARG && out_bad == NULL);
        CHECK(mf_deser_ev(wire, cb, NULL) == HR_POINTER);

        // Corrupt value_serialization_type to non-zero -> E_INVALIDARG
        BYTE *bad_mode = (BYTE *)cotask_alloc(cb);
        CHECK(bad_mode != NULL);
        memcpy(bad_mode, wire, cb);
        DWORD attr_len = rd_u32(bad_mode + 24);
        CHECK(28u + attr_len + 4u <= cb);
        wr_u32(bad_mode + 28u + attr_len, 1u);
        CHECK(mf_deser_ev(bad_mode, cb, &out_bad) == HR_INVALIDARG && out_bad == NULL);
        cotask_free(bad_mode);

        // Positive round-trip (from unaligned copy)
        BYTE *unaligned = (BYTE *)cotask_alloc(cb + 2u);
        CHECK(unaligned != NULL);
        memcpy(unaligned + 1, wire, cb);
        void *ev2_raw = NULL;
        CHECK(mf_deser_ev(unaligned + 1, cb, &ev2_raw) == HR_OK && ev2_raw);
        EventObj *ev2 = (EventObj *)ev2_raw;

        DWORD met = 0;
        GUID ext = kZeroGuid;
        HRESULT st = -1;
        RawPropVar got_pv;
        memset(&got_pv, 0, sizeof(got_pv));
        CHECK(ev2->lpVtbl->GetType(ev2, &met) == HR_OK && met == 77u);
        CHECK(ev2->lpVtbl->GetExtendedType(ev2, &ext) == HR_OK && memcmp(&ext, &kExtGuid, 16) == 0);
        CHECK(ev2->lpVtbl->GetStatus(ev2, &st) == HR_OK && st == (HRESULT)0x00000001L);
        CHECK(ev2->lpVtbl->GetValue(ev2, &got_pv) == HR_OK);
        CHECK(got_pv.vt == PV_UI4 && (uint32_t)got_pv.a == 0x13572468u);
        pv_clear(&got_pv);

        UINT32 attr_u32 = 0;
        WCHAR attr_str[32];
        UINT32 attr_str_len = 0;
        CHECK(ev2->lpVtbl->base.GetUINT32(ev2, &kAttrKeyU32, &attr_u32) == HR_OK && attr_u32 == 0xCAFEBABEu);
        CHECK(ev2->lpVtbl->base.GetString(ev2, &kAttrKeyStr, attr_str, 32u, &attr_str_len) == HR_OK);
        CHECK(wcscmp(attr_str, L"win7-event") == 0);

        ev2->lpVtbl->base.Release(ev2);
        ev->lpVtbl->base.Release(ev);
        cotask_free(unaligned);
        cotask_free(wire);
    }

    // 3b. VT_EMPTY, VT_LPWSTR, VT_BLOB, VT_CLSID, VT_VECTOR|VT_UI4
    {
        // VT_EMPTY
        void *ev_e = NULL;
        CHECK(mf_create_ev(1u, &kZeroGuid, HR_OK, NULL, &ev_e) == HR_OK);
        DWORD cb = 0;
        BYTE *wire = NULL;
        CHECK(mf_ser_ev(ev_e, &cb, &wire) == HR_OK && wire);
        void *ev_e2 = NULL;
        CHECK(mf_deser_ev(wire, cb, &ev_e2) == HR_OK && ev_e2);
        RawPropVar got;
        memset(&got, 0, sizeof(got));
        CHECK(((EventObj *)ev_e2)->lpVtbl->GetValue(ev_e2, &got) == HR_OK && got.vt == PV_EMPTY);
        ((EventObj *)ev_e2)->lpVtbl->base.Release(ev_e2);
        ((EventObj *)ev_e)->lpVtbl->base.Release(ev_e);
        cotask_free(wire);

        // VT_LPWSTR
        WCHAR *ws = (WCHAR *)cotask_alloc(sizeof(L"abc107"));
        CHECK(ws != NULL);
        memcpy(ws, L"abc107", sizeof(L"abc107"));
        RawPropVar pv_w;
        memset(&pv_w, 0, sizeof(pv_w));
        pv_w.vt = PV_LPWSTR;
        pv_w.a = (uint64_t)(uintptr_t)ws;
        void *ev_w = NULL;
        CHECK(mf_create_ev(2u, &kZeroGuid, HR_OK, &pv_w, &ev_w) == HR_OK);
        pv_clear(&pv_w);
        cb = 0; wire = NULL;
        CHECK(mf_ser_ev(ev_w, &cb, &wire) == HR_OK && wire);
        void *ev_w2 = NULL;
        CHECK(mf_deser_ev(wire, cb, &ev_w2) == HR_OK && ev_w2);
        memset(&got, 0, sizeof(got));
        CHECK(((EventObj *)ev_w2)->lpVtbl->GetValue(ev_w2, &got) == HR_OK && got.vt == PV_LPWSTR);
        CHECK(wcscmp((const WCHAR *)(uintptr_t)got.a, L"abc107") == 0);
        pv_clear(&got);
        ((EventObj *)ev_w2)->lpVtbl->base.Release(ev_w2);
        ((EventObj *)ev_w)->lpVtbl->base.Release(ev_w);
        cotask_free(wire);

        // VT_BLOB
        BYTE *bb = (BYTE *)cotask_alloc(5);
        CHECK(bb != NULL);
        memcpy(bb, "BLOB!", 5);
        RawPropVar pv_b;
        memset(&pv_b, 0, sizeof(pv_b));
        pv_b.vt = PV_BLOB;
        pv_b.a = 5u;
        pv_b.b = (uint64_t)(uintptr_t)bb;
        void *ev_b = NULL;
        CHECK(mf_create_ev(3u, &kZeroGuid, HR_OK, &pv_b, &ev_b) == HR_OK);
        pv_clear(&pv_b);
        cb = 0; wire = NULL;
        CHECK(mf_ser_ev(ev_b, &cb, &wire) == HR_OK && wire);
        void *ev_b2 = NULL;
        CHECK(mf_deser_ev(wire, cb, &ev_b2) == HR_OK && ev_b2);
        memset(&got, 0, sizeof(got));
        CHECK(((EventObj *)ev_b2)->lpVtbl->GetValue(ev_b2, &got) == HR_OK && got.vt == PV_BLOB);
        CHECK((uint32_t)got.a == 5u && memcmp((const void *)(uintptr_t)got.b, "BLOB!", 5) == 0);
        pv_clear(&got);
        ((EventObj *)ev_b2)->lpVtbl->base.Release(ev_b2);
        ((EventObj *)ev_b)->lpVtbl->base.Release(ev_b);
        cotask_free(wire);

        // VT_CLSID
        GUID *cg = (GUID *)cotask_alloc(sizeof(GUID));
        CHECK(cg != NULL);
        *cg = kExtGuid;
        RawPropVar pv_c;
        memset(&pv_c, 0, sizeof(pv_c));
        pv_c.vt = PV_CLSID;
        pv_c.a = (uint64_t)(uintptr_t)cg;
        void *ev_c = NULL;
        CHECK(mf_create_ev(4u, &kZeroGuid, HR_OK, &pv_c, &ev_c) == HR_OK);
        pv_clear(&pv_c);
        cb = 0; wire = NULL;
        CHECK(mf_ser_ev(ev_c, &cb, &wire) == HR_OK && wire);
        void *ev_c2 = NULL;
        CHECK(mf_deser_ev(wire, cb, &ev_c2) == HR_OK && ev_c2);
        memset(&got, 0, sizeof(got));
        CHECK(((EventObj *)ev_c2)->lpVtbl->GetValue(ev_c2, &got) == HR_OK && got.vt == PV_CLSID);
        CHECK(memcmp((const void *)(uintptr_t)got.a, &kExtGuid, 16) == 0);
        pv_clear(&got);
        ((EventObj *)ev_c2)->lpVtbl->base.Release(ev_c2);
        ((EventObj *)ev_c)->lpVtbl->base.Release(ev_c);
        cotask_free(wire);

        // VT_VECTOR | VT_UI4
        uint32_t *vec = (uint32_t *)cotask_alloc(12);
        CHECK(vec != NULL);
        vec[0] = 11u; vec[1] = 22u; vec[2] = 33u;
        RawPropVar pv_v;
        memset(&pv_v, 0, sizeof(pv_v));
        pv_v.vt = PV_VEC_UI4;
        pv_v.a = 3u;
        pv_v.b = (uint64_t)(uintptr_t)vec;
        void *ev_v = NULL;
        CHECK(mf_create_ev(5u, &kZeroGuid, HR_OK, &pv_v, &ev_v) == HR_OK);
        pv_clear(&pv_v);
        cb = 0; wire = NULL;
        CHECK(mf_ser_ev(ev_v, &cb, &wire) == HR_OK && wire);
        void *ev_v2 = NULL;
        CHECK(mf_deser_ev(wire, cb, &ev_v2) == HR_OK && ev_v2);
        memset(&got, 0, sizeof(got));
        CHECK(((EventObj *)ev_v2)->lpVtbl->GetValue(ev_v2, &got) == HR_OK && got.vt == PV_VEC_UI4);
        CHECK((uint32_t)got.a == 3u);
        const uint32_t *out_vec = (const uint32_t *)(uintptr_t)got.b;
        CHECK(out_vec[0] == 11u && out_vec[1] == 22u && out_vec[2] == 33u);
        pv_clear(&got);
        ((EventObj *)ev_v2)->lpVtbl->base.Release(ev_v2);
        ((EventObj *)ev_v)->lpVtbl->base.Release(ev_v);
        cotask_free(wire);
    }

    // 3c. VT_UNKNOWN: NULL, IMFMediaType inline, and generic COM marshal by-ref
    {
        // NULL VT_UNKNOWN
        RawPropVar pv_u;
        memset(&pv_u, 0, sizeof(pv_u));
        pv_u.vt = PV_UNKNOWN;
        pv_u.a = 0;
        void *ev_un = NULL;
        CHECK(mf_create_ev(10u, &kZeroGuid, HR_OK, &pv_u, &ev_un) == HR_OK);
        DWORD cb = 0;
        BYTE *wire = NULL;
        CHECK(mf_ser_ev(ev_un, &cb, &wire) == HR_OK && wire);
        void *ev_un2 = NULL;
        CHECK(mf_deser_ev(wire, cb, &ev_un2) == HR_OK && ev_un2);
        RawPropVar got;
        memset(&got, 0, sizeof(got));
        CHECK(((EventObj *)ev_un2)->lpVtbl->GetValue(ev_un2, &got) == HR_OK);
        CHECK(got.vt == PV_UNKNOWN && got.a == 0);
        ((EventObj *)ev_un2)->lpVtbl->base.Release(ev_un2);
        ((EventObj *)ev_un)->lpVtbl->base.Release(ev_un);
        cotask_free(wire);

        // IMFMediaType inside VT_UNKNOWN
        void *mt_raw = NULL;
        CHECK(mf_create_mt(&mt_raw) == HR_OK && mt_raw);
        AttrObj *mt = (AttrObj *)mt_raw;
        CHECK(mt->lpVtbl->SetGUID(mt, &kMF_MT_MAJOR_TYPE, &kMFMediaType_Video) == HR_OK);
        CHECK(mt->lpVtbl->SetGUID(mt, &kMF_MT_SUBTYPE, &kMFVideoFormat_NV12) == HR_OK);

        pv_u.vt = PV_UNKNOWN;
        pv_u.a = (uint64_t)(uintptr_t)mt;
        void *ev_mt = NULL;
        CHECK(mf_create_ev(11u, &kZeroGuid, HR_OK, &pv_u, &ev_mt) == HR_OK);
        cb = 0; wire = NULL;
        CHECK(mf_ser_ev(ev_mt, &cb, &wire) == HR_OK && wire);
        void *ev_mt2 = NULL;
        CHECK(mf_deser_ev(wire, cb, &ev_mt2) == HR_OK && ev_mt2);
        memset(&got, 0, sizeof(got));
        CHECK(((EventObj *)ev_mt2)->lpVtbl->GetValue(ev_mt2, &got) == HR_OK);
        CHECK(got.vt == PV_UNKNOWN && got.a != 0);
        AttrObj *got_mt = (AttrObj *)(uintptr_t)got.a;
        GUID sub = kZeroGuid;
        CHECK(got_mt->lpVtbl->GetGUID(got_mt, &kMF_MT_SUBTYPE, &sub) == HR_OK);
        CHECK(memcmp(&sub, &kMFVideoFormat_NV12, 16) == 0);
        pv_clear(&got);
        ((EventObj *)ev_mt2)->lpVtbl->base.Release(ev_mt2);
        ((EventObj *)ev_mt)->lpVtbl->base.Release(ev_mt);
        mt->lpVtbl->Release(mt);
        cotask_free(wire);

        // Generic IMFAttributes inside VT_UNKNOWN (marshal by-ref)
        HRESULT (WINAPI *co_init)(void *, DWORD) = (void *)GetProcAddress(ole, "CoInitializeEx");
        void (WINAPI *co_uninit)(void) = (void *)GetProcAddress(ole, "CoUninitialize");
        CHECK(co_init && co_uninit && co_init(NULL, 0) >= 0);
        void *attrs_raw = NULL;
        CHECK(mf_create_attrs(&attrs_raw, 1u) == HR_OK && attrs_raw);
        AttrObj *attrs = (AttrObj *)attrs_raw;
        CHECK(attrs->lpVtbl->SetUINT32(attrs, &kAttrKeyU32, 0x55AA1122u) == HR_OK);

        pv_u.vt = PV_UNKNOWN;
        pv_u.a = (uint64_t)(uintptr_t)attrs;
        void *ev_a = NULL;
        CHECK(mf_create_ev(12u, &kZeroGuid, HR_OK, &pv_u, &ev_a) == HR_OK);
        cb = 0; wire = NULL;
        CHECK(mf_ser_ev(ev_a, &cb, &wire) == HR_OK && wire);
        void *ev_a2 = NULL;
        CHECK(mf_deser_ev(wire, cb, &ev_a2) == HR_OK && ev_a2);
        memset(&got, 0, sizeof(got));
        CHECK(((EventObj *)ev_a2)->lpVtbl->GetValue(ev_a2, &got) == HR_OK);
        CHECK(got.vt == PV_UNKNOWN && got.a != 0);
        AttrObj *got_a = (AttrObj *)(uintptr_t)got.a;
        UINT32 got_u = 0;
        CHECK(got_a->lpVtbl->GetUINT32(got_a, &kAttrKeyU32, &got_u) == HR_OK && got_u == 0x55AA1122u);
        pv_clear(&got);
        ((EventObj *)ev_a2)->lpVtbl->base.Release(ev_a2);
        ((EventObj *)ev_a)->lpVtbl->base.Release(ev_a);
        attrs->lpVtbl->Release(attrs);
        cotask_free(wire);
        co_uninit();
    }

    // ------------------------------------------------------------------------
    // 4. MFStreamDescriptorProtectMediaType: negative + positive + ownership
    // ------------------------------------------------------------------------
    {
        CHECK(mf_protect_sd(NULL, &kProtSubtype) == HR_POINTER);

        void *mt0_raw = NULL;
        void *mt1_raw = NULL;
        CHECK(mf_create_mt(&mt0_raw) == HR_OK && mt0_raw);
        CHECK(mf_create_mt(&mt1_raw) == HR_OK && mt1_raw);
        AttrObj *mt0 = (AttrObj *)mt0_raw;
        AttrObj *mt1 = (AttrObj *)mt1_raw;
        CHECK(mt0->lpVtbl->SetGUID(mt0, &kMF_MT_MAJOR_TYPE, &kMFMediaType_Video) == HR_OK);
        CHECK(mt0->lpVtbl->SetGUID(mt0, &kMF_MT_SUBTYPE, &kMFVideoFormat_NV12) == HR_OK);
        CHECK(mt1->lpVtbl->SetGUID(mt1, &kMF_MT_SUBTYPE, &kMFAudioFormat_PCM) == HR_OK);

        // Non-stream-descriptor COM object must be rejected cleanly
        CHECK(mf_protect_sd(mt0, &kProtSubtype) == HR_INVALIDARG);

        void *mts[2] = { mt0, mt1 };
        void *sd_raw = NULL;
        CHECK(mf_create_sd(1u, 2u, mts, &sd_raw) == HR_OK && sd_raw);
        StreamDescObj *sd = (StreamDescObj *)sd_raw;

        CHECK(mf_protect_sd(sd, NULL) == HR_POINTER);

        // Unaligned subtype GUID
        BYTE raw_sub[18];
        memset(raw_sub, 0, sizeof(raw_sub));
        memcpy(raw_sub + 1, &kProtSubtype, 16);
        CHECK(mf_protect_sd(sd, (const GUID *)(raw_sub + 1)) == HR_OK);

        // Caller's original mt0 is untouched (ownership preserved)
        GUID orig_major = kZeroGuid;
        CHECK(mt0->lpVtbl->GetGUID(mt0, &kMF_MT_MAJOR_TYPE, &orig_major) == HR_OK);
        CHECK(memcmp(&orig_major, &kMFMediaType_Video, 16) == 0);

        // Handler's media types are wrapped with MFMediaType_Protected + kProtSubtype
        void *mth_raw = NULL;
        CHECK(sd->lpVtbl->GetMediaTypeHandler(sd, &mth_raw) == HR_OK && mth_raw);
        MthObj *mth = (MthObj *)mth_raw;
        GUID mth_major = kZeroGuid;
        CHECK(mth->lpVtbl->GetMajorType(mth, &mth_major) == HR_OK);
        CHECK(memcmp(&mth_major, &kMFMediaType_Protected, 16) == 0);

        const GUID expected_subs[2] = { kMFVideoFormat_NV12, kMFAudioFormat_PCM };
        for (DWORD i = 0; i < 2u; ++i) {
            void *w_raw = NULL;
            CHECK(mth->lpVtbl->GetMediaTypeByIndex(mth, i, &w_raw) == HR_OK && w_raw);
            AttrObj *w = (AttrObj *)w_raw;
            GUID wm = kZeroGuid, ws = kZeroGuid;
            CHECK(w->lpVtbl->GetGUID(w, &kMF_MT_MAJOR_TYPE, &wm) == HR_OK);
            CHECK(w->lpVtbl->GetGUID(w, &kMF_MT_SUBTYPE, &ws) == HR_OK);
            CHECK(memcmp(&wm, &kMFMediaType_Protected, 16) == 0);
            CHECK(memcmp(&ws, &kProtSubtype, 16) == 0);

            void *u_raw = NULL;
            CHECK(mf_unwrap_mt(w, &u_raw) == HR_OK && u_raw);
            AttrObj *u = (AttrObj *)u_raw;
            GUID us = kZeroGuid;
            CHECK(u->lpVtbl->GetGUID(u, &kMF_MT_SUBTYPE, &us) == HR_OK);
            CHECK(memcmp(&us, &expected_subs[i], 16) == 0);
            u->lpVtbl->Release(u);
            w->lpVtbl->Release(w);
        }

        mth->lpVtbl->Release(mth);
        sd->lpVtbl->base.Release(sd);
        mt1->lpVtbl->Release(mt1);
        mt0->lpVtbl->Release(mt0);
    }

    CHECK(mf_shutdown() == HR_OK);
    puts("PASS zero_event107");
    return 0;
}
