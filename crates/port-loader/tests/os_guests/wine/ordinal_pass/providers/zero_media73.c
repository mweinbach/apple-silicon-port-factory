// Dynamic Win64 guest test for retail-verified mf.dll exports:
//   MFReadSequencerSegmentOffset, CopyPropertyStore,
//   ExtractPropVariant, AppendPropVariant, ConvertPropVariant.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

typedef HRESULT (WINAPI *PfnMFCreateSequencerSegmentOffset)(DWORD, INT64, void *);
typedef HRESULT (WINAPI *PfnMFReadSequencerSegmentOffset)(const void *, DWORD *, INT64 *);
typedef HRESULT (WINAPI *PfnCopyPropertyStore)(const GUID *, void *, void *);
typedef HRESULT (WINAPI *PfnExtractPropVariant)(const void *, void *, ULONG *);
typedef HRESULT (WINAPI *PfnAppendPropVariant)(void *, const void *);
typedef HRESULT (WINAPI *PfnConvertPropVariant)(void *, WORD);

typedef HRESULT (WINAPI *PfnCreatePropertyStore)(void **);
typedef HRESULT (WINAPI *PfnCreatePropVariant)(void *, WORD, const void *, ULONG);
typedef HRESULT (WINAPI *PfnDestroyPropVariant)(void *);
typedef HRESULT (WINAPI *PfnPropVariantClear)(void *);
typedef void   *(WINAPI *PfnCoTaskMemAlloc)(SIZE_T);
typedef WCHAR  *(WINAPI *PfnSysAllocStringLen)(const WCHAR *, UINT);

#define HR_OK                  ((HRESULT)0x00000000L)
#define HR_NOINTERFACE         ((HRESULT)0x80004002L)
#define HR_POINTER             ((HRESULT)0x80004003L)
#define HR_FAIL                ((HRESULT)0x80004005L)
#define HR_UNEXPECTED          ((HRESULT)0x8000FFFFL)
#define HR_CO_CLASSSTRING      ((HRESULT)0x800401F3L)
#define HR_INVALIDARG          ((HRESULT)0x80070057L)
#define HR_OVERFLOW            ((HRESULT)0x80070216L)
#define HR_BUFFERTOOSMALL      ((HRESULT)0xC00D36B1L)
#define HR_TYPE_NOT_SUPPORTED  ((HRESULT)0xC00D36E7L)
#define HR_TYPE_NOT_ALLOWED    ((HRESULT)0xC00D36E8L)
#define HR_PROP_EMPTY          ((HRESULT)0xC00D36E9L)
#define HR_VEC_NOT_ALLOWED     ((HRESULT)0xC00D36EBL)
#define HR_PROP_READ_ONLY      ((HRESULT)0xC00D3E8EL)

#define VT_EMPTY_C    0u
#define VT_I4_C       3u
#define VT_R4_C       4u
#define VT_R8_C       5u
#define VT_BSTR_C     8u
#define VT_BOOL_C     11u
#define VT_UNKNOWN_C  13u
#define VT_DECIMAL_C  14u
#define VT_UI4_C      19u
#define VT_I8_C       20u
#define VT_UI8_C      21u
#define VT_LPSTR_C    30u
#define VT_LPWSTR_C   31u
#define VT_FILETIME_C 64u
#define VT_BLOB_C     65u
#define VT_CLSID_C    72u
#define VT_VECTOR_C   0x1000u

static const GUID kClsidSegmentOffset = {
    0x19c3bd54u, 0x00ecu, 0x4362u,
    { 0xbdu, 0xd3u, 0x04u, 0xb5u, 0x7au, 0xb9u, 0x6du, 0x47u }
};

static const GUID kGuidNull = { 0, 0, 0, { 0, 0, 0, 0, 0, 0, 0, 0 } };
static const GUID kFmtA = {
    0x11111111u, 0x2222u, 0x3333u,
    { 0x44u, 0x44u, 0x55u, 0x55u, 0x55u, 0x55u, 0x55u, 0x55u }
};
static const GUID kFmtB = {
    0xaaaaaaaau, 0xbbbbu, 0xccccu,
    { 0xddu, 0xddu, 0xeeu, 0xeeu, 0xeeu, 0xeeu, 0xeeu, 0xeeu }
};

typedef struct PropKey {
    GUID fmtid;
    DWORD pid;
} PropKey;

typedef struct PropStoreVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetCount)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetAt)(void *, DWORD, PropKey *);
    HRESULT (STDMETHODCALLTYPE *GetValue)(void *, const PropKey *, void *);
    HRESULT (STDMETHODCALLTYPE *SetValue)(void *, const PropKey *, const void *);
    HRESULT (STDMETHODCALLTYPE *Commit)(void *);
} PropStoreVtbl;

typedef struct {
    const PropStoreVtbl *lpVtbl;
} PropStoreObj;

// Guest-implemented IUnknown for AddRef/Release and E_NOINTERFACE checks.
typedef struct UnkVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
} UnkVtbl;

typedef struct GuestUnk {
    const UnkVtbl *lpVtbl;
    LONG refs;
    LONG addrefs;
    LONG releases;
} GuestUnk;

static HRESULT STDMETHODCALLTYPE guest_unk_qi(void *self, const GUID *riid, void **ppv) {
    (void)self;
    (void)riid;
    if (ppv) *ppv = NULL;
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE guest_unk_addref(void *self) {
    GuestUnk *u = (GuestUnk *)self;
    u->addrefs++;
    return (ULONG)(++u->refs);
}

static ULONG STDMETHODCALLTYPE guest_unk_release(void *self) {
    GuestUnk *u = (GuestUnk *)self;
    u->releases++;
    return (ULONG)(--u->refs);
}

static const UnkVtbl g_guest_unk_vtbl = {
    guest_unk_qi,
    guest_unk_addref,
    guest_unk_release,
};

// Guest-implemented retail CSeqSegmentOffset layout (+0x10 id, +0x18 offset).
typedef struct GuestSegOffset {
    const UnkVtbl *lpVtbl;
    LONG refs;
    DWORD pad0;
    DWORD id;
    DWORD pad1;
    INT64 offset;
    LONG qis;
    LONG releases;
} GuestSegOffset;

static HRESULT STDMETHODCALLTYPE guest_seg_qi(void *self, const GUID *riid, void **ppv) {
    GuestSegOffset *s = (GuestSegOffset *)self;
    s->qis++;
    if (!ppv) return HR_POINTER;
    if (riid && memcmp(riid, &kClsidSegmentOffset, sizeof(GUID)) == 0) {
        s->refs++;
        *ppv = self;
        return HR_OK;
    }
    *ppv = NULL;
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE guest_seg_addref(void *self) {
    GuestSegOffset *s = (GuestSegOffset *)self;
    return (ULONG)(++s->refs);
}

static ULONG STDMETHODCALLTYPE guest_seg_release(void *self) {
    GuestSegOffset *s = (GuestSegOffset *)self;
    s->releases++;
    return (ULONG)(--s->refs);
}

static const UnkVtbl g_guest_seg_vtbl = {
    guest_seg_qi,
    guest_seg_addref,
    guest_seg_release,
};

// Custom guest destination IPropertyStore to verify MF_E_PROPERTY_READ_ONLY skip & error propagation.
typedef struct CustomDestStore {
    const PropStoreVtbl *lpVtbl;
    LONG refs;
    DWORD fail_pid;
    HRESULT fail_hr;
    DWORD accepted;
} CustomDestStore;

static HRESULT STDMETHODCALLTYPE cds_qi(void *self, const GUID *riid, void **ppv) {
    (void)self;
    (void)riid;
    if (ppv) *ppv = NULL;
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE cds_addref(void *self) {
    CustomDestStore *s = (CustomDestStore *)self;
    return (ULONG)(++s->refs);
}

static ULONG STDMETHODCALLTYPE cds_release(void *self) {
    CustomDestStore *s = (CustomDestStore *)self;
    return (ULONG)(--s->refs);
}

static HRESULT STDMETHODCALLTYPE cds_get_count(void *self, DWORD *pc) {
    (void)self;
    if (pc) *pc = 0;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE cds_get_at(void *self, DWORD idx, PropKey *pk) {
    (void)self;
    (void)idx;
    (void)pk;
    return HR_INVALIDARG;
}

static HRESULT STDMETHODCALLTYPE cds_get_value(void *self, const PropKey *pk, void *pv) {
    (void)self;
    (void)pk;
    (void)pv;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE cds_set_value(void *self, const PropKey *pk, const void *pv) {
    CustomDestStore *s = (CustomDestStore *)self;
    (void)pv;
    if (pk->pid == s->fail_pid) {
        return s->fail_hr;
    }
    s->accepted++;
    return HR_OK;
}

static HRESULT STDMETHODCALLTYPE cds_commit(void *self) {
    (void)self;
    return HR_OK;
}

static const PropStoreVtbl g_custom_dest_vtbl = {
    cds_qi,
    cds_addref,
    cds_release,
    cds_get_count,
    cds_get_at,
    cds_get_value,
    cds_set_value,
    cds_commit,
};

static void put_u16(BYTE *p, WORD v) { memcpy(p, &v, 2); }
static void put_u32(BYTE *p, DWORD v) { memcpy(p, &v, 4); }
static void put_u64(BYTE *p, uint64_t v) { memcpy(p, &v, 8); }
static void put_ptr(BYTE *p, const void *v) { memcpy(p, &v, sizeof(v)); }

static WORD get_u16(const BYTE *p) { WORD v = 0; memcpy(&v, p, 2); return v; }
static DWORD get_u32(const BYTE *p) { DWORD v = 0; memcpy(&v, p, 4); return v; }
static INT32 get_i32(const BYTE *p) { INT32 v = 0; memcpy(&v, p, 4); return v; }
static uint64_t get_u64(const BYTE *p) { uint64_t v = 0; memcpy(&v, p, 8); return v; }
static float get_f32(const BYTE *p) { float v = 0.0f; memcpy(&v, p, 4); return v; }
static double get_f64(const BYTE *p) { double v = 0.0; memcpy(&v, p, 8); return v; }
static void *get_ptr(const BYTE *p) { void *v = NULL; memcpy(&v, p, sizeof(v)); return v; }

static WCHAR *dup_cotask_wide(PfnCoTaskMemAlloc alloc_fn, const WCHAR *s) {
    size_t len = wcslen(s) + 1u;
    WCHAR *p = (WCHAR *)alloc_fn(len * sizeof(WCHAR));
    if (p) memcpy(p, s, len * sizeof(WCHAR));
    return p;
}

static char *dup_cotask_ansi(PfnCoTaskMemAlloc alloc_fn, const char *s) {
    size_t len = strlen(s) + 1u;
    char *p = (char *)alloc_fn(len);
    if (p) memcpy(p, s, len);
    return p;
}

int main(void) {
    HMODULE mf = LoadLibraryA("mf.dll");
    HMODULE mfplat = LoadLibraryA("mfplat.dll");
    HMODULE ole32 = LoadLibraryA("ole32.dll");
    HMODULE oleaut32 = LoadLibraryA("oleaut32.dll");
    CHECK(mf && mfplat && ole32 && oleaut32);
    CHECK(is_port_builtin(mf) && is_port_builtin(mfplat));

    PfnMFCreateSequencerSegmentOffset mf_create_seg =
        (PfnMFCreateSequencerSegmentOffset)(void *)GetProcAddress(mf, "MFCreateSequencerSegmentOffset");
    PfnMFReadSequencerSegmentOffset mf_read_seg =
        (PfnMFReadSequencerSegmentOffset)(void *)GetProcAddress(mf, "MFReadSequencerSegmentOffset");
    PfnCopyPropertyStore copy_store =
        (PfnCopyPropertyStore)(void *)GetProcAddress(mf, "CopyPropertyStore");
    PfnExtractPropVariant extract_pv =
        (PfnExtractPropVariant)(void *)GetProcAddress(mf, "ExtractPropVariant");
    PfnAppendPropVariant append_pv =
        (PfnAppendPropVariant)(void *)GetProcAddress(mf, "AppendPropVariant");
    PfnConvertPropVariant convert_pv =
        (PfnConvertPropVariant)(void *)GetProcAddress(mf, "ConvertPropVariant");
    CHECK(mf_create_seg && mf_read_seg && copy_store && extract_pv && append_pv && convert_pv);

    PfnCreatePropertyStore create_store =
        (PfnCreatePropertyStore)(void *)GetProcAddress(mfplat, "CreatePropertyStore");
    PfnCreatePropVariant create_pv =
        (PfnCreatePropVariant)(void *)GetProcAddress(mfplat, "CreatePropVariant");
    PfnDestroyPropVariant destroy_pv =
        (PfnDestroyPropVariant)(void *)GetProcAddress(mfplat, "DestroyPropVariant");
    PfnPropVariantClear pv_clear =
        (PfnPropVariantClear)(void *)GetProcAddress(ole32, "PropVariantClear");
    PfnCoTaskMemAlloc cotask_alloc =
        (PfnCoTaskMemAlloc)(void *)GetProcAddress(ole32, "CoTaskMemAlloc");
    PfnSysAllocStringLen sys_alloc_len =
        (PfnSysAllocStringLen)(void *)GetProcAddress(oleaut32, "SysAllocStringLen");
    CHECK(create_store && create_pv && destroy_pv && pv_clear && cotask_alloc && sys_alloc_len);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    memset(ro_page, 0, 64);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));

    // =========================================================================
    // 1. MFReadSequencerSegmentOffset
    // =========================================================================
    {
        DWORD id = 0;
        INT64 off = 0;
        CHECK(mf_read_seg(NULL, &id, &off) == HR_POINTER);

        BYTE bad[24];
        memset(bad, 0, sizeof(bad));
        put_u16(bad, VT_UI4_C);
        CHECK(mf_read_seg(bad, &id, &off) == HR_INVALIDARG);

        memset(bad, 0, sizeof(bad));
        put_u16(bad, VT_UNKNOWN_C);
        CHECK(mf_read_seg(bad, &id, &off) == HR_INVALIDARG);

        GuestUnk dummy = { &g_guest_unk_vtbl, 1, 0, 0 };
        put_ptr(bad + 8, &dummy);
        CHECK(mf_read_seg(bad, &id, &off) == HR_NOINTERFACE);

        // Unaligned native MFCreateSequencerSegmentOffset round-trip.
        BYTE unaligned_pv[26];
        memset(unaligned_pv, 0, sizeof(unaligned_pv));
        BYTE *pv = unaligned_pv + 1;
        CHECK(mf_create_seg(91u, -4455667788LL, pv) == HR_OK);

        BYTE out_buf[20];
        memset(out_buf, 0, sizeof(out_buf));
        CHECK(mf_read_seg(pv, (DWORD *)(out_buf + 1), (INT64 *)(out_buf + 7)) == HR_OK);
        DWORD got_id = 0;
        INT64 got_off = 0;
        memcpy(&got_id, out_buf + 1, 4);
        memcpy(&got_off, out_buf + 7, 8);
        CHECK(got_id == 91u && got_off == -4455667788LL);

        // Optional NULL output pointers & read-only output guard.
        id = 0;
        off = 0;
        CHECK(mf_read_seg(pv, &id, NULL) == HR_OK && id == 91u);
        CHECK(mf_read_seg(pv, NULL, &off) == HR_OK && off == -4455667788LL);
        CHECK(mf_read_seg(pv, NULL, NULL) == HR_OK);
        CHECK(mf_read_seg(pv, (DWORD *)ro_page, &off) == HR_POINTER);
        CHECK(pv_clear(pv) == HR_OK);

        // Retail CLSID_SegmentOffset QI fallback object.
        GuestSegOffset gseg = { &g_guest_seg_vtbl, 1, 0, 404u, 0, 123456789LL, 0, 0 };
        BYTE qpv[24];
        memset(qpv, 0, sizeof(qpv));
        put_u16(qpv, VT_UNKNOWN_C);
        put_ptr(qpv + 8, &gseg);
        id = 0;
        off = 0;
        CHECK(mf_read_seg(qpv, &id, &off) == HR_OK);
        CHECK(id == 404u && off == 123456789LL && gseg.qis == 1 && gseg.releases == 1 && gseg.refs == 1);
    }

    // =========================================================================
    // 2. CopyPropertyStore
    // =========================================================================
    {
        PropStoreObj *src = NULL;
        PropStoreObj *dst_all = NULL;
        PropStoreObj *dst_filt = NULL;
        CHECK(create_store((void **)&src) == HR_OK && src);
        CHECK(create_store((void **)&dst_all) == HR_OK && dst_all);
        CHECK(create_store((void **)&dst_filt) == HR_OK && dst_filt);

        CHECK(copy_store(&kGuidNull, NULL, src) == HR_INVALIDARG);
        CHECK(copy_store(&kGuidNull, dst_all, NULL) == HR_INVALIDARG);
        CHECK(copy_store(NULL, dst_all, src) == HR_POINTER);

        PropKey k1 = { kFmtA, 1u };
        PropKey k2 = { kFmtA, 2u };
        PropKey k3 = { kFmtB, 3u };

        BYTE v1[24], v2[24], v3[24];
        memset(v1, 0, sizeof(v1));
        put_u16(v1, VT_UI4_C);
        put_u32(v1 + 8, 111u);

        memset(v2, 0, sizeof(v2));
        put_u16(v2, VT_LPWSTR_C);
        put_ptr(v2 + 8, dup_cotask_wide(cotask_alloc, L"media73-prop"));

        memset(v3, 0, sizeof(v3));
        put_u16(v3, VT_UI4_C);
        put_u32(v3 + 8, 333u);

        CHECK(src->lpVtbl->SetValue(src, &k1, v1) == HR_OK);
        CHECK(src->lpVtbl->SetValue(src, &k2, v2) == HR_OK);
        CHECK(src->lpVtbl->SetValue(src, &k3, v3) == HR_OK);
        CHECK(pv_clear(v2) == HR_OK);

        // GUID_NULL copies all 3 keys.
        CHECK(copy_store(&kGuidNull, dst_all, src) == HR_OK);
        DWORD cnt = 0;
        CHECK(dst_all->lpVtbl->GetCount(dst_all, &cnt) == HR_OK && cnt == 3u);

        // Unaligned FMTID filter copies only the 2 keys in kFmtA.
        BYTE unaligned_guid[18];
        memcpy(unaligned_guid + 1, &kFmtA, sizeof(GUID));
        CHECK(copy_store((const GUID *)(unaligned_guid + 1), dst_filt, src) == HR_OK);
        cnt = 0;
        CHECK(dst_filt->lpVtbl->GetCount(dst_filt, &cnt) == HR_OK && cnt == 2u);

        BYTE got[24];
        memset(got, 0, sizeof(got));
        CHECK(dst_filt->lpVtbl->GetValue(dst_filt, &k2, got) == HR_OK);
        CHECK(get_u16(got) == VT_LPWSTR_C && wcscmp((const WCHAR *)get_ptr(got + 8), L"media73-prop") == 0);
        CHECK(pv_clear(got) == HR_OK);

        // MF_E_PROPERTY_READ_ONLY is skipped; other failures propagate.
        CustomDestStore ro_dest = { &g_custom_dest_vtbl, 1, 2u, HR_PROP_READ_ONLY, 0u };
        CHECK(copy_store(&kGuidNull, &ro_dest, src) == HR_OK);
        CHECK(ro_dest.accepted == 2u);

        CustomDestStore err_dest = { &g_custom_dest_vtbl, 1, 2u, HR_FAIL, 0u };
        CHECK(copy_store(&kGuidNull, &err_dest, src) == HR_FAIL);

        src->lpVtbl->Release(src);
        dst_all->lpVtbl->Release(dst_all);
        dst_filt->lpVtbl->Release(dst_filt);
    }

    // =========================================================================
    // 3. ExtractPropVariant
    // =========================================================================
    {
        ULONG cb = 0;
        BYTE buf[64];
        BYTE pv[24];
        memset(pv, 0, sizeof(pv));

        CHECK(extract_pv(NULL, buf, &cb) == HR_POINTER);
        CHECK(extract_pv(pv, buf, NULL) == HR_POINTER);
        CHECK(extract_pv(pv, buf, &cb) == HR_PROP_EMPTY);

        put_u16(pv, VT_VECTOR_C | VT_UI4_C);
        CHECK(extract_pv(pv, buf, &cb) == HR_VEC_NOT_ALLOWED);

        memset(pv, 0, sizeof(pv));
        put_u16(pv, VT_DECIMAL_C);
        CHECK(extract_pv(pv, buf, &cb) == HR_TYPE_NOT_ALLOWED);

        // Zero-length VT_BLOB returns E_INVALIDARG.
        memset(pv, 0, sizeof(pv));
        put_u16(pv, VT_BLOB_C);
        cb = 16;
        CHECK(extract_pv(pv, buf, &cb) == HR_INVALIDARG);

        // VT_UI4 size query + extract.
        memset(pv, 0, sizeof(pv));
        put_u16(pv, VT_UI4_C);
        put_u32(pv + 8, 0xCAFEBABEu);
        cb = 0;
        CHECK(extract_pv(pv, NULL, &cb) == HR_BUFFERTOOSMALL && cb == 4u);
        DWORD dw = 0;
        CHECK(extract_pv(pv, &dw, &cb) == HR_OK && dw == 0xCAFEBABEu && cb == 4u);

        // VT_BOOL: 2-byte VARIANT_BOOL, 4-byte Win32 BOOL, and 8-byte E_UNEXPECTED.
        memset(pv, 0, sizeof(pv));
        put_u16(pv, VT_BOOL_C);
        put_u16(pv + 8, 0xFFFFu);
        WORD vb = 0;
        cb = 2;
        CHECK(extract_pv(pv, &vb, &cb) == HR_OK && vb == 0xFFFFu && cb == 2u);
        DWORD wb = 0;
        cb = 4;
        CHECK(extract_pv(pv, &wb, &cb) == HR_OK && wb == 1u && cb == 2u);
        cb = 8;
        CHECK(extract_pv(pv, buf, &cb) == HR_UNEXPECTED);

        // VT_LPWSTR & VT_LPSTR.
        memset(pv, 0, sizeof(pv));
        put_u16(pv, VT_LPWSTR_C);
        put_ptr(pv + 8, dup_cotask_wide(cotask_alloc, L"extract-w"));
        cb = 0;
        CHECK(extract_pv(pv, NULL, &cb) == HR_BUFFERTOOSMALL && cb == 20u);
        CHECK(extract_pv(pv, buf, &cb) == HR_OK && cb == 20u);
        CHECK(wcscmp((const WCHAR *)buf, L"extract-w") == 0);
        CHECK(pv_clear(pv) == HR_OK);

        memset(pv, 0, sizeof(pv));
        put_u16(pv, VT_LPSTR_C);
        put_ptr(pv + 8, dup_cotask_ansi(cotask_alloc, "ansi-ok"));
        cb = sizeof(buf);
        CHECK(extract_pv(pv, buf, &cb) == HR_OK && cb == 8u && strcmp((const char *)buf, "ansi-ok") == 0);
        CHECK(pv_clear(pv) == HR_OK);

        // VT_CLSID & VT_BLOB via CreatePropVariant.
        CHECK(create_pv(pv, VT_CLSID_C, &kFmtA, sizeof(GUID)) == HR_OK);
        GUID out_g;
        memset(&out_g, 0, sizeof(out_g));
        cb = sizeof(GUID);
        CHECK(extract_pv(pv, &out_g, &cb) == HR_OK && cb == sizeof(GUID));
        CHECK(memcmp(&out_g, &kFmtA, sizeof(GUID)) == 0);
        CHECK(destroy_pv(pv) == HR_OK);

        const BYTE blob_in[5] = { 1, 2, 3, 4, 5 };
        CHECK(create_pv(pv, VT_BLOB_C, blob_in, 5u) == HR_OK);
        memset(buf, 0, sizeof(buf));
        cb = sizeof(buf);
        CHECK(extract_pv(pv, buf, &cb) == HR_OK && cb == 5u && memcmp(buf, blob_in, 5) == 0);
        CHECK(destroy_pv(pv) == HR_OK);

        // VT_UNKNOWN AddRefs the extracted interface pointer.
        GuestUnk unk = { &g_guest_unk_vtbl, 1, 0, 0 };
        memset(pv, 0, sizeof(pv));
        put_u16(pv, VT_UNKNOWN_C);
        put_ptr(pv + 8, &unk);
        void *extracted = NULL;
        cb = sizeof(extracted);
        CHECK(extract_pv(pv, &extracted, &cb) == HR_OK);
        CHECK(extracted == &unk && unk.addrefs == 1 && unk.refs == 2);
        guest_unk_release(extracted);
        CHECK(unk.refs == 1);
    }

    // =========================================================================
    // 4. AppendPropVariant
    // =========================================================================
    {
        BYTE dst[24], s1[24], s2[24], s3[24], empty[24];
        memset(dst, 0, sizeof(dst));
        memset(s1, 0, sizeof(s1));
        memset(s2, 0, sizeof(s2));
        memset(s3, 0, sizeof(s3));
        memset(empty, 0, sizeof(empty));

        put_u16(s1, VT_UI4_C);
        put_u32(s1 + 8, 10u);
        put_u16(s2, VT_UI4_C);
        put_u32(s2 + 8, 20u);
        put_u16(s3, VT_I4_C);
        put_u32(s3 + 8, 30u);

        // Aliased & null pointers fail with E_POINTER.
        CHECK(append_pv(s1, s1) == HR_POINTER);
        CHECK(append_pv(NULL, s1) == HR_POINTER);
        CHECK(append_pv(dst, NULL) == HR_POINTER);

        // Empty + scalar => scalar copy.
        CHECK(append_pv(dst, s1) == HR_OK);
        CHECK(get_u16(dst) == VT_UI4_C && get_u32(dst + 8) == 10u);

        // Mismatched base types fail without mutating dst.
        CHECK(append_pv(dst, s3) == HR_TYPE_NOT_SUPPORTED);
        CHECK(get_u16(dst) == VT_UI4_C && get_u32(dst + 8) == 10u);

        // Scalar + scalar => 2-element VT_VECTOR | VT_UI4.
        CHECK(append_pv(dst, s2) == HR_OK);
        CHECK(get_u16(dst) == (VT_VECTOR_C | VT_UI4_C) && get_u32(dst + 8) == 2u);

        // Vector + scalar => 3-element vector; + empty => no-op.
        put_u32(s2 + 8, 30u);
        CHECK(append_pv(dst, s2) == HR_OK);
        CHECK(get_u32(dst + 8) == 3u);
        CHECK(append_pv(dst, empty) == HR_OK && get_u32(dst + 8) == 3u);
        const DWORD *elems = (const DWORD *)get_ptr(dst + 16);
        CHECK(elems && elems[0] == 10u && elems[1] == 20u && elems[2] == 30u);
        CHECK(pv_clear(dst) == HR_OK);

        // VT_LPWSTR + VT_LPWSTR => vector of 2 strings.
        BYTE w1[24], w2[24];
        memset(w1, 0, sizeof(w1));
        memset(w2, 0, sizeof(w2));
        put_u16(w1, VT_LPWSTR_C);
        put_ptr(w1 + 8, dup_cotask_wide(cotask_alloc, L"one"));
        put_u16(w2, VT_LPWSTR_C);
        put_ptr(w2 + 8, dup_cotask_wide(cotask_alloc, L"two"));
        CHECK(append_pv(w1, w2) == HR_OK);
        CHECK(get_u16(w1) == (VT_VECTOR_C | VT_LPWSTR_C) && get_u32(w1 + 8) == 2u);
        const WCHAR *const *ws = (const WCHAR *const *)get_ptr(w1 + 16);
        CHECK(ws && wcscmp(ws[0], L"one") == 0 && wcscmp(ws[1], L"two") == 0);
        CHECK(pv_clear(w1) == HR_OK);
        CHECK(pv_clear(w2) == HR_OK);

        // VT_BSTR + VT_BSTR => vector of 2 BSTRs.
        BYTE b1[24], b2[24];
        memset(b1, 0, sizeof(b1));
        memset(b2, 0, sizeof(b2));
        put_u16(b1, VT_BSTR_C);
        put_ptr(b1 + 8, sys_alloc_len(L"ba", 2u));
        put_u16(b2, VT_BSTR_C);
        put_ptr(b2 + 8, sys_alloc_len(L"bb", 2u));
        CHECK(append_pv(b1, b2) == HR_OK);
        CHECK(get_u16(b1) == (VT_VECTOR_C | VT_BSTR_C) && get_u32(b1 + 8) == 2u);
        CHECK(pv_clear(b1) == HR_OK);
        CHECK(pv_clear(b2) == HR_OK);

        // VT_UNKNOWN + VT_UNKNOWN AddRefs source pointer, PropVariantClear releases both.
        GuestUnk u1 = { &g_guest_unk_vtbl, 1, 0, 0 };
        GuestUnk u2 = { &g_guest_unk_vtbl, 1, 0, 0 };
        BYTE up1[24], up2[24];
        memset(up1, 0, sizeof(up1));
        memset(up2, 0, sizeof(up2));
        put_u16(up1, VT_UNKNOWN_C);
        put_ptr(up1 + 8, &u1);
        put_u16(up2, VT_UNKNOWN_C);
        put_ptr(up2 + 8, &u2);
        CHECK(append_pv(up1, up2) == HR_OK);
        CHECK(u1.addrefs == 0 && u2.addrefs == 1 && u2.refs == 2);
        CHECK(pv_clear(up1) == HR_OK);
        CHECK(u1.refs == 0 && u2.refs == 1);

        // VT_DECIMAL & overflow count errors.
        BYTE dec[24];
        memset(dec, 0, sizeof(dec));
        put_u16(dec, VT_DECIMAL_C);
        CHECK(append_pv(dst, dec) == HR_TYPE_NOT_ALLOWED);

        BYTE ov[24];
        memset(ov, 0, sizeof(ov));
        put_u16(ov, VT_VECTOR_C | VT_UI4_C);
        put_u32(ov + 8, 0xFFFFFFFFu);
        CHECK(append_pv(ov, s1) == HR_OVERFLOW);
    }

    // =========================================================================
    // 5. ConvertPropVariant
    // =========================================================================
    {
        CHECK(convert_pv(NULL, VT_UI4_C) == HR_POINTER);
        CHECK(convert_pv(ro_page, VT_UI4_C) == HR_POINTER);

        BYTE pv[24];
        memset(pv, 0, sizeof(pv));
        CHECK(convert_pv(pv, VT_VECTOR_C | VT_UI4_C) == HR_VEC_NOT_ALLOWED);

        // VT_I4 -> VT_R8 via VariantChangeType.
        put_u16(pv, VT_I4_C);
        put_u32(pv + 8, (DWORD)(-25));
        CHECK(convert_pv(pv, VT_R8_C) == HR_OK);
        CHECK(get_u16(pv) == VT_R8_C && get_f64(pv + 8) == -25.0);

        // VT_LPWSTR -> VT_BOOL ("YeS", "off", invalid).
        memset(pv, 0, sizeof(pv));
        put_u16(pv, VT_LPWSTR_C);
        put_ptr(pv + 8, dup_cotask_wide(cotask_alloc, L"YeS"));
        CHECK(convert_pv(pv, VT_BOOL_C) == HR_OK);
        CHECK(get_u16(pv) == VT_BOOL_C && get_u16(pv + 8) == 0xFFFFu);

        memset(pv, 0, sizeof(pv));
        put_u16(pv, VT_LPWSTR_C);
        put_ptr(pv + 8, dup_cotask_wide(cotask_alloc, L"off"));
        CHECK(convert_pv(pv, VT_BOOL_C) == HR_OK);
        CHECK(get_u16(pv) == VT_BOOL_C && get_u16(pv + 8) == 0x0000u);

        memset(pv, 0, sizeof(pv));
        put_u16(pv, VT_LPWSTR_C);
        put_ptr(pv + 8, dup_cotask_wide(cotask_alloc, L"bogus"));
        CHECK(convert_pv(pv, VT_BOOL_C) == HR_INVALIDARG);
        CHECK(get_u16(pv) == VT_LPWSTR_C);
        CHECK(pv_clear(pv) == HR_OK);

        // VT_LPWSTR -> parenthesized signed int, empty -> VT_EMPTY, float, CLSID.
        put_u16(pv, VT_LPWSTR_C);
        put_ptr(pv + 8, dup_cotask_wide(cotask_alloc, L"(-77)"));
        CHECK(convert_pv(pv, VT_I4_C) == HR_OK);
        CHECK(get_u16(pv) == VT_I4_C && get_i32(pv + 8) == -77);

        memset(pv, 0, sizeof(pv));
        put_u16(pv, VT_LPWSTR_C);
        put_ptr(pv + 8, dup_cotask_wide(cotask_alloc, L""));
        CHECK(convert_pv(pv, VT_UI4_C) == HR_OK);
        CHECK(get_u16(pv) == VT_EMPTY_C);

        put_u16(pv, VT_LPWSTR_C);
        put_ptr(pv + 8, dup_cotask_wide(cotask_alloc, L"3.25"));
        CHECK(convert_pv(pv, VT_R4_C) == HR_OK);
        CHECK(get_u16(pv) == VT_R4_C && get_f32(pv + 8) == 3.25f);

        memset(pv, 0, sizeof(pv));
        put_u16(pv, VT_LPWSTR_C);
        put_ptr(pv + 8, dup_cotask_wide(cotask_alloc, L"{19c3bd54-00ec-4362-bdd3-04b57ab96d47}"));
        CHECK(convert_pv(pv, VT_CLSID_C) == HR_OK);
        CHECK(get_u16(pv) == VT_CLSID_C);
        CHECK(memcmp(get_ptr(pv + 8), &kClsidSegmentOffset, sizeof(GUID)) == 0);
        CHECK(pv_clear(pv) == HR_OK);

        put_u16(pv, VT_LPWSTR_C);
        put_ptr(pv + 8, dup_cotask_wide(cotask_alloc, L"not-a-guid"));
        CHECK(convert_pv(pv, VT_CLSID_C) == HR_CO_CLASSSTRING);
        CHECK(pv_clear(pv) == HR_OK);

        // VT_I8 <-> VT_FILETIME <-> VT_UI8.
        put_u16(pv, VT_I8_C);
        put_u64(pv + 8, 0x01DB112233445566ULL);
        CHECK(convert_pv(pv, VT_FILETIME_C) == HR_OK && get_u16(pv) == VT_FILETIME_C);
        CHECK(convert_pv(pv, VT_UI8_C) == HR_OK && get_u16(pv) == VT_UI8_C);
        CHECK(get_u64(pv + 8) == 0x01DB112233445566ULL);

        // VT_UI4 -> VT_LPWSTR -> VT_BLOB -> VT_LPWSTR.
        memset(pv, 0, sizeof(pv));
        put_u16(pv, VT_UI4_C);
        put_u32(pv + 8, 9001u);
        CHECK(convert_pv(pv, VT_LPWSTR_C) == HR_OK && get_u16(pv) == VT_LPWSTR_C);
        CHECK(wcscmp((const WCHAR *)get_ptr(pv + 8), L"9001") == 0);
        CHECK(convert_pv(pv, VT_BLOB_C) == HR_OK && get_u16(pv) == VT_BLOB_C);
        CHECK(get_u32(pv + 8) == 10u);
        CHECK(convert_pv(pv, VT_LPWSTR_C) == HR_OK && get_u16(pv) == VT_LPWSTR_C);
        CHECK(wcscmp((const WCHAR *)get_ptr(pv + 8), L"9001") == 0);
        CHECK(pv_clear(pv) == HR_OK);

        // Disallowed conversion fails cleanly.
        put_u16(pv, VT_UI4_C);
        put_u32(pv + 8, 7u);
        CHECK(convert_pv(pv, VT_FILETIME_C) == HR_TYPE_NOT_ALLOWED);
        CHECK(get_u16(pv) == VT_UI4_C);
    }

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    puts("PASS zero_media73");
    return 0;
}
