// Dynamic Win64 guest test for retail x64 mfplat.dll guest-local helpers:
// MFPlatformBigEndian, MFPlatformLittleEndian, FormatTagFromWfx,
// ValidateWaveFormat, GetAMSubtypeFromD3DFormat, GetD3DFormatFromMFSubtype,
// MFAppendCollection, MFCreateMemoryStream, MFSerializeMediaTypeToStream,
// MFDeserializeMediaTypeFromStream, PropVariantToStream, PropVariantFromStream,
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>

typedef BOOL    (WINAPI *PfnEndian)(void);
typedef WORD    (WINAPI *PfnFormatTagFromWfx)(const void *);
typedef BOOL    (WINAPI *PfnValidateWaveFormat)(void *);
typedef GUID    (WINAPI *PfnGetAMSubtypeFromD3DFormat)(DWORD);
typedef DWORD   (WINAPI *PfnGetD3DFormatFromMFSubtype)(const GUID *);
typedef HRESULT (WINAPI *PfnMFCreateCollection)(void **);
typedef HRESULT (WINAPI *PfnMFAppendCollection)(void *, void *);
typedef HRESULT (WINAPI *PfnMFCreateAttributes)(void **, UINT32);
typedef HRESULT (WINAPI *PfnMFCreateMediaType)(void **);
typedef HRESULT (WINAPI *PfnMFCreateMemoryStream)(const BYTE *, ULONG, BOOL, IStream **);
typedef HRESULT (WINAPI *PfnMFSerializeMediaTypeToStream)(void *, IStream *);
typedef HRESULT (WINAPI *PfnMFDeserializeMediaTypeFromStream)(void **, IStream *);
typedef HRESULT (WINAPI *PfnPropVariantToStream)(IStream *, const void *);
typedef HRESULT (WINAPI *PfnPropVariantFromStream)(IStream *, void *);
typedef IStream *(WINAPI *PfnSHCreateMemStream)(const BYTE *, UINT);
typedef HRESULT (WINAPI *PfnPropVariantClear)(void *);
typedef WCHAR  *(WINAPI *PfnSysAllocStringLen)(const WCHAR *, UINT);
typedef void    (WINAPI *PfnSysFreeString)(WCHAR *);
typedef UINT    (WINAPI *PfnSysStringByteLen)(WCHAR *);

// Minimal Win64 COM vtables matching mfobjects.h.
typedef struct CollMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetElementCount)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetElement)(void *, DWORD, IUnknown **);
    HRESULT (STDMETHODCALLTYPE *AddElement)(void *, IUnknown *);
} CollMiniVtbl;
typedef struct { const CollMiniVtbl *lpVtbl; } CollMini;

typedef struct AttrMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    void *slots_3_to_6[4];
    HRESULT (STDMETHODCALLTYPE *GetUINT32)(void *, REFGUID, UINT32 *);
    void *slots_8_to_9[2];
    HRESULT (STDMETHODCALLTYPE *GetGUID)(void *, REFGUID, GUID *);
    void *slots_11_to_20[10];
    HRESULT (STDMETHODCALLTYPE *SetUINT32)(void *, REFGUID, UINT32);
    void *slots_22_to_23[2];
    HRESULT (STDMETHODCALLTYPE *SetGUID)(void *, REFGUID, REFGUID);
    void *slots_25_to_32[8];
    HRESULT (STDMETHODCALLTYPE *GetType)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetExtendedType)(void *, GUID *);
    HRESULT (STDMETHODCALLTYPE *GetStatus)(void *, HRESULT *);
    HRESULT (STDMETHODCALLTYPE *GetValue)(void *, void *);
} AttrMiniVtbl;
typedef struct { const AttrMiniVtbl *lpVtbl; } AttrMini;

static const GUID MF_MT_MAJOR_TYPE_G =
    {0x48eba18e, 0xf8c9, 0x4687, {0xbf, 0x11, 0x0a, 0x74, 0xc9, 0xf9, 0x6a, 0x8f}};
static const GUID MF_MT_SUBTYPE_G =
    {0xf7e34c9a, 0x42e8, 0x4714, {0xb7, 0x4b, 0xcb, 0x29, 0xd7, 0x2c, 0x35, 0xe5}};
static const GUID MF_MAJOR_VIDEO_G =
    {0x73646976, 0x0000, 0x0010, {0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71}};
static const GUID KS_SUBTYPE_PCM_G =
    {0x00000001, 0x0000, 0x0010, {0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71}};
static const GUID KS_SUBTYPE_FLOAT_G =
    {0x00000003, 0x0000, 0x0010, {0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71}};
static const GUID AM_RGB24_G =
    {0xe436eb7d, 0x524f, 0x11ce, {0x9f, 0x53, 0x00, 0x20, 0xaf, 0x0b, 0xa7, 0x70}};
static const GUID AM_ARGB32_G =
    {0x773c9ac0, 0x3274, 0x11d0, {0xb7, 0x24, 0x00, 0xaa, 0x00, 0x6c, 0x1a, 0x01}};
static const GUID AM_ARGB4444_G =
    {0x6e6415e6, 0x5c24, 0x425f, {0x93, 0xcd, 0x80, 0x10, 0x2b, 0x3d, 0x1c, 0xca}};
static const GUID AM_A2R10G10B10_G =
    {0x2f8bb76d, 0xb644, 0x4550, {0xac, 0xf3, 0xd3, 0x0c, 0xaa, 0x65, 0xd5, 0xc5}};
static const GUID AM_A2B10G10R10_G =
    {0x576f7893, 0xbdf6, 0x48c4, {0x87, 0x5f, 0xae, 0x7b, 0x81, 0x83, 0x45, 0x67}};
static const GUID MF_NV12_G =
    {0x3231564e, 0x0000, 0x0010, {0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71}};
static const GUID LOCAL_IID_ISTREAM =
    {0x0000000c, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID LOCAL_IID_ISEQSTREAM =
    {0x0c733a30, 0x2a1c, 0x11ce, {0xad, 0xe5, 0x00, 0xaa, 0x00, 0x44, 0x77, 0x3d}};

static void put_u16(BYTE *p, WORD v) { memcpy(p, &v, 2); }
static void put_u32(BYTE *p, DWORD v) { memcpy(p, &v, 4); }
static void put_u64(BYTE *p, UINT64 v) { memcpy(p, &v, 8); }
static void put_ptr(BYTE *p, const void *v) { memcpy(p, &v, sizeof(v)); }
static WORD get_u16(const BYTE *p) { WORD v = 0; memcpy(&v, p, 2); return v; }
static DWORD get_u32(const BYTE *p) { DWORD v = 0; memcpy(&v, p, 4); return v; }
static void *get_ptr(const BYTE *p) { void *v = NULL; memcpy(&v, p, sizeof(v)); return v; }

static void fill_wfx(BYTE *b, WORD tag, WORD ch, DWORD rate, DWORD avg, WORD align, WORD bits, WORD cb) {
    memset(b, 0, 18);
    put_u16(b + 0, tag);
    put_u16(b + 2, ch);
    put_u32(b + 4, rate);
    put_u32(b + 8, avg);
    put_u16(b + 12, align);
    put_u16(b + 14, bits);
    put_u16(b + 16, cb);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE mf = LoadLibraryW(L"mfplat.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE aut = LoadLibraryW(L"oleaut32.dll");
    HMODULE shl = LoadLibraryW(L"shlwapi.dll");
    CHECK(k32 && mf && ole && aut && shl);
    CHECK(is_port_builtin(k32) && is_port_builtin(mf));

    PfnEndian big_endian = (void *)GetProcAddress(mf, "MFPlatformBigEndian");
    PfnEndian little_endian = (void *)GetProcAddress(mf, "MFPlatformLittleEndian");
    PfnFormatTagFromWfx format_tag = (void *)GetProcAddress(mf, "FormatTagFromWfx");
    PfnValidateWaveFormat validate_wfx = (void *)GetProcAddress(mf, "ValidateWaveFormat");
    PfnGetAMSubtypeFromD3DFormat am_from_d3d = (void *)GetProcAddress(mf, "GetAMSubtypeFromD3DFormat");
    PfnGetD3DFormatFromMFSubtype d3d_from_mf = (void *)GetProcAddress(mf, "GetD3DFormatFromMFSubtype");
    PfnMFCreateCollection make_coll = (void *)GetProcAddress(mf, "MFCreateCollection");
    PfnMFAppendCollection append_coll = (void *)GetProcAddress(mf, "MFAppendCollection");
    PfnMFCreateAttributes make_attrs = (void *)GetProcAddress(mf, "MFCreateAttributes");
    PfnMFCreateMediaType make_mt = (void *)GetProcAddress(mf, "MFCreateMediaType");
    PfnMFCreateMemoryStream make_memstm = (void *)GetProcAddress(mf, "MFCreateMemoryStream");
    PfnMFSerializeMediaTypeToStream ser_mt = (void *)GetProcAddress(mf, "MFSerializeMediaTypeToStream");
    PfnMFDeserializeMediaTypeFromStream deser_mt = (void *)GetProcAddress(mf, "MFDeserializeMediaTypeFromStream");
    PfnPropVariantToStream pv_to_stm = (void *)GetProcAddress(mf, "PropVariantToStream");
    PfnPropVariantFromStream pv_from_stm = (void *)GetProcAddress(mf, "PropVariantFromStream");
    PfnSHCreateMemStream sh_memstm = (void *)GetProcAddress(shl, "SHCreateMemStream");
    PfnPropVariantClear pv_clear = (void *)GetProcAddress(ole, "PropVariantClear");
    PfnSysAllocStringLen sys_alloc = (void *)GetProcAddress(aut, "SysAllocStringLen");
    PfnSysFreeString sys_free = (void *)GetProcAddress(aut, "SysFreeString");
    PfnSysStringByteLen sys_blen = (void *)GetProcAddress(aut, "SysStringByteLen");
    CHECK(big_endian && little_endian && format_tag && validate_wfx);
    CHECK(am_from_d3d && d3d_from_mf && make_coll && append_coll);
    CHECK(make_attrs && make_mt && make_memstm);
    CHECK(ser_mt && deser_mt && pv_to_stm && pv_from_stm);
    CHECK(sh_memstm && pv_clear && sys_alloc && sys_free && sys_blen);

    // 1. Endianness helpers.
    CHECK(big_endian() == FALSE);
    CHECK(little_endian() == TRUE);

    // 2. FormatTagFromWfx & ValidateWaveFormat (including unaligned buffers & in-place fixup).
    {
        BYTE raw_unaligned[44];
        BYTE *wfx = raw_unaligned + 1;
        fill_wfx(wfx, 1, 2, 48000, 1234, 77, 16, 0);
        CHECK(format_tag(wfx) == 1);
        CHECK(validate_wfx(wfx) == TRUE);
        CHECK(get_u16(wfx + 12) == 4);
        CHECK(get_u32(wfx + 8) == 192000u);

        fill_wfx(wfx, 1, 2, 44100, 0, 0, 12, 0);
        CHECK(validate_wfx(wfx) == FALSE);
        fill_wfx(wfx, 3, 2, 48000, 0, 0, 32, 0);
        CHECK(format_tag(wfx) == 3 && validate_wfx(wfx) == TRUE);
        CHECK(get_u16(wfx + 12) == 8 && get_u32(wfx + 8) == 384000u);
        fill_wfx(wfx, 3, 2, 48000, 0, 0, 16, 0);
        CHECK(validate_wfx(wfx) == FALSE);

        memset(wfx, 0, 40);
        fill_wfx(wfx, 0xFFFE, 2, 48000, 0, 0, 24, 22);
        put_u16(wfx + 18, 24);
        put_u32(wfx + 20, 3);
        memcpy(wfx + 24, &KS_SUBTYPE_PCM_G, 16);
        CHECK(format_tag(wfx) == 1 && validate_wfx(wfx) == TRUE);
        CHECK(get_u16(wfx + 12) == 6 && get_u32(wfx + 8) == 288000u);

        put_u16(wfx + 18, 32); // validBits > wBitsPerSample
        CHECK(validate_wfx(wfx) == FALSE);
        put_u16(wfx + 18, 24);
        memcpy(wfx + 24, &KS_SUBTYPE_FLOAT_G, 16);
        CHECK(format_tag(wfx) == 3 && validate_wfx(wfx) == TRUE);
        put_u16(wfx + 16, 20); // cbSize < 22
        CHECK(format_tag(wfx) == 0 && validate_wfx(wfx) == FALSE);
        CHECK(format_tag(NULL) == 0 && validate_wfx(NULL) == FALSE);
    }

    // 3. GetAMSubtypeFromD3DFormat (Win64 hidden sret) & GetD3DFormatFromMFSubtype.
    {
        GUID zero = am_from_d3d(0);
        GUID expected_zero = {0};
        CHECK(memcmp(&zero, &expected_zero, 16) == 0);
        CHECK(d3d_from_mf(&zero) == 0);
        CHECK(d3d_from_mf(NULL) == 0);

        GUID g_rgb24 = am_from_d3d(20);
        GUID g_argb32 = am_from_d3d(21);
        GUID g_a4444 = am_from_d3d(26);
        GUID g_x4444 = am_from_d3d(30);
        GUID g_a2r10 = am_from_d3d(35);
        GUID g_a2b10 = am_from_d3d(31);
        GUID g_nv12 = am_from_d3d(0x3231564eu);
        CHECK(memcmp(&g_rgb24, &AM_RGB24_G, 16) == 0);
        CHECK(memcmp(&g_argb32, &AM_ARGB32_G, 16) == 0);
        CHECK(memcmp(&g_a4444, &AM_ARGB4444_G, 16) == 0);
        CHECK(memcmp(&g_x4444, &AM_ARGB4444_G, 16) == 0);
        CHECK(memcmp(&g_a2r10, &AM_A2R10G10B10_G, 16) == 0);
        CHECK(memcmp(&g_a2b10, &AM_A2B10G10R10_G, 16) == 0);
        CHECK(memcmp(&g_nv12, &MF_NV12_G, 16) == 0);

        // Unaligned GUID lookup + duplicate ARGB4444 reverse priority (0x1a).
        BYTE unaligned_guid[20];
        memcpy(unaligned_guid + 1, &AM_ARGB4444_G, 16);
        CHECK(d3d_from_mf((const GUID *)(const void *)(unaligned_guid + 1)) == 26u);
        CHECK(d3d_from_mf(&AM_RGB24_G) == 20u);
        CHECK(d3d_from_mf(&AM_ARGB32_G) == 21u);
        CHECK(d3d_from_mf(&AM_A2R10G10B10_G) == 35u);
        CHECK(d3d_from_mf(&AM_A2B10G10R10_G) == 31u);
        CHECK(d3d_from_mf(&MF_NV12_G) == 0x3231564eu);
        CHECK(d3d_from_mf(&MF_MT_MAJOR_TYPE_G) == 0u);
    }

    // 4. MFAppendCollection (including self-append and NULL checks).
    {
        CHECK(append_coll(NULL, NULL) == E_POINTER);
        CollMini *dst = NULL, *src = NULL;
        CHECK(make_coll((void **)&dst) == S_OK && dst);
        CHECK(make_coll((void **)&src) == S_OK && src);
        CHECK(append_coll(dst, NULL) == E_POINTER);
        CHECK(append_coll(NULL, src) == E_POINTER);

        AttrMini *a = NULL, *b = NULL, *c = NULL;
        CHECK(make_attrs((void **)&a, 1) == S_OK && a);
        CHECK(make_attrs((void **)&b, 1) == S_OK && b);
        CHECK(make_attrs((void **)&c, 1) == S_OK && c);
        CHECK(dst->lpVtbl->AddElement(dst, (IUnknown *)a) == S_OK);
        CHECK(src->lpVtbl->AddElement(src, (IUnknown *)b) == S_OK);
        CHECK(src->lpVtbl->AddElement(src, (IUnknown *)c) == S_OK);

        CHECK(append_coll(dst, src) == S_OK);
        DWORD count = 0;
        CHECK(dst->lpVtbl->GetElementCount(dst, &count) == S_OK && count == 3);
        IUnknown *elem = NULL;
        CHECK(dst->lpVtbl->GetElement(dst, 2, &elem) == S_OK && elem == (IUnknown *)c);
        elem->lpVtbl->Release(elem);

        CHECK(append_coll(src, src) == S_OK);
        CHECK(src->lpVtbl->GetElementCount(src, &count) == S_OK && count == 4);

        a->lpVtbl->Release(a);
        b->lpVtbl->Release(b);
        c->lpVtbl->Release(c);
        src->lpVtbl->Release(src);
        dst->lpVtbl->Release(dst);
    }

    // 5. MFCreateMemoryStream (borrowed & owned, Read/Write/Seek/Stat/CopyTo/QI).
    {
        BYTE backing[8] = {'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H'};
        IStream *borrowed = NULL, *owned = NULL;
        CHECK(make_memstm(NULL, 4, FALSE, &borrowed) == E_POINTER);
        CHECK(make_memstm(backing, 8, FALSE, &borrowed) == S_OK && borrowed);
        CHECK(make_memstm(backing, 8, TRUE, &owned) == S_OK && owned);
        backing[0] = 'Z';

        void *qi = NULL;
        CHECK(IStream_QueryInterface(borrowed, &LOCAL_IID_ISTREAM, &qi) == S_OK && qi);
        IStream_Release((IStream *)qi);
        CHECK(IStream_QueryInterface(borrowed, &LOCAL_IID_ISEQSTREAM, &qi) == S_OK && qi);
        IStream_Release((IStream *)qi);
        CHECK(IStream_QueryInterface(borrowed, &MF_MT_MAJOR_TYPE_G, &qi) == E_NOINTERFACE);

        BYTE rd[4] = {0};
        ULONG got = 0;
        CHECK(IStream_Read(borrowed, rd, 4, &got) == S_OK && got == 4 && memcmp(rd, "ZBCD", 4) == 0);
        CHECK(IStream_Write(borrowed, "12", 2, &got) == E_NOTIMPL);

        LARGE_INTEGER mv = {0};
        ULARGE_INTEGER pos = {0};
        mv.QuadPart = -2;
        CHECK(IStream_Seek(borrowed, mv, STREAM_SEEK_END, &pos) == S_OK && pos.QuadPart == 6);
        mv.QuadPart = 99;
        CHECK(IStream_Seek(borrowed, mv, STREAM_SEEK_SET, &pos) == E_INVALIDARG);
        CHECK(IStream_Commit(borrowed, 0) == S_OK);
        ULARGE_INTEGER sz = {0};
        sz.QuadPart = 16;
        CHECK(IStream_SetSize(borrowed, sz) == E_NOTIMPL);
        STATSTG st = {0};
        CHECK(IStream_Stat(borrowed, &st, STATFLAG_NONAME) == S_OK && st.cbSize.QuadPart == 8);

        ULONG wrote = 0;
        CHECK(IStream_Write(owned, "XY", 2, &wrote) == S_OK && wrote == 2);
        CHECK(IStream_Write(owned, "0123456789", 10, &wrote) == (HRESULT)0x80030070L && wrote == 0);

        IStream *copy_dst = sh_memstm(NULL, 0);
        CHECK(copy_dst != NULL);
        ULARGE_INTEGER cb = {0}, cread = {0}, cwritten = {0};
        cb.QuadPart = 5;
        CHECK(IStream_CopyTo(owned, copy_dst, cb, &cread, &cwritten) == S_OK);
        CHECK(cread.QuadPart == 5 && cwritten.QuadPart == 5);
        mv.QuadPart = 0;
        CHECK(IStream_Seek(copy_dst, mv, STREAM_SEEK_SET, &pos) == S_OK);
        BYTE copied[5] = {0};
        CHECK(IStream_Read(copy_dst, copied, 5, &got) == S_OK && got == 5 && memcmp(copied, "XYCDE", 5) == 0);

        IStream_Release(copy_dst);
        IStream_Release(owned);
        IStream_Release(borrowed);
    }

    // 6. MFSerializeMediaTypeToStream & MFDeserializeMediaTypeFromStream.
    {
        IStream *stm = sh_memstm(NULL, 0);
        CHECK(stm != NULL);
        AttrMini *mt = NULL;
        CHECK(make_mt((void **)&mt) == S_OK && mt);
        CHECK(mt->lpVtbl->SetGUID(mt, &MF_MT_MAJOR_TYPE_G, &MF_MAJOR_VIDEO_G) == S_OK);
        CHECK(mt->lpVtbl->SetGUID(mt, &MF_MT_SUBTYPE_G, &MF_NV12_G) == S_OK);
        CHECK(mt->lpVtbl->SetUINT32(mt, &AM_RGB24_G, 4242u) == S_OK);

        CHECK(ser_mt(mt, NULL) == E_POINTER);
        CHECK(ser_mt(mt, stm) == S_OK);
        CHECK(ser_mt(NULL, stm) == S_OK);

        LARGE_INTEGER z = {0};
        CHECK(IStream_Seek(stm, z, STREAM_SEEK_SET, NULL) == S_OK);
        AttrMini *mt2 = NULL;
        CHECK(deser_mt(NULL, stm) == E_INVALIDARG);
        CHECK(deser_mt((void **)&mt2, NULL) == E_POINTER);
        CHECK(deser_mt((void **)&mt2, stm) == S_OK && mt2);
        GUID got_sub = {0};
        UINT32 got_u32 = 0;
        CHECK(mt2->lpVtbl->GetGUID(mt2, &MF_MT_SUBTYPE_G, &got_sub) == S_OK);
        CHECK(memcmp(&got_sub, &MF_NV12_G, 16) == 0);
        CHECK(mt2->lpVtbl->GetUINT32(mt2, &AM_RGB24_G, &got_u32) == S_OK && got_u32 == 4242u);
        mt2->lpVtbl->Release(mt2);

        void *mt_null = (void *)(uintptr_t)0x1234;
        CHECK(deser_mt(&mt_null, stm) == S_OK && mt_null == NULL);

        mt->lpVtbl->Release(mt);
        IStream_Release(stm);
    }

    // 7. PropVariantToStream & PropVariantFromStream.
    {
        IStream *stm = sh_memstm(NULL, 0);
        CHECK(stm != NULL);

        BYTE pv_empty[24] = {0};
        CHECK(pv_to_stm(NULL, pv_empty) == E_INVALIDARG);
        CHECK(pv_to_stm(stm, NULL) == E_INVALIDARG);
        CHECK(pv_to_stm(stm, pv_empty) == (HRESULT)0x8007065EL);

        IStream *stm2 = sh_memstm(NULL, 0);
        CHECK(stm2 != NULL);

        BYTE pv_u32[24] = {0};
        put_u16(pv_u32, 19); // VT_UI4
        put_u32(pv_u32 + 8, 0x13572468u);
        CHECK(pv_to_stm(stm2, pv_u32) == S_OK);

        BYTE pv_i8[24] = {0};
        put_u16(pv_i8, 20); // VT_I8
        put_u64(pv_i8 + 8, 0x1122334455667788ULL);
        CHECK(pv_to_stm(stm2, pv_i8) == S_OK);

        WCHAR *bstr = sys_alloc(L"mf!", 3);
        CHECK(bstr != NULL);
        BYTE pv_bstr[24] = {0};
        put_u16(pv_bstr, 8); // VT_BSTR
        put_ptr(pv_bstr + 8, bstr);
        CHECK(pv_to_stm(stm2, pv_bstr) == S_OK);
        sys_free(bstr);

        BYTE pv_lpstr[24] = {0};
        put_u16(pv_lpstr, 30); // VT_LPSTR
        put_ptr(pv_lpstr + 8, "hello");
        CHECK(pv_to_stm(stm2, pv_lpstr) == S_OK);

        BYTE pv_lpwstr[24] = {0};
        put_u16(pv_lpwstr, 31); // VT_LPWSTR
        put_ptr(pv_lpwstr + 8, L"wide");
        CHECK(pv_to_stm(stm2, pv_lpwstr) == S_OK);

        BYTE blob_data[4] = {9, 8, 7, 6};
        BYTE pv_vec[24] = {0};
        put_u16(pv_vec, 0x1011); // VT_VECTOR | VT_UI1
        put_u32(pv_vec + 8, 4);
        put_ptr(pv_vec + 16, blob_data);
        CHECK(pv_to_stm(stm2, pv_vec) == S_OK);

        BYTE pv_clsid[24] = {0};
        put_u16(pv_clsid, 72); // VT_CLSID
        put_ptr(pv_clsid + 8, &AM_ARGB32_G);
        CHECK(pv_to_stm(stm2, pv_clsid) == S_OK);

        LARGE_INTEGER z = {0};
        CHECK(IStream_Seek(stm2, z, STREAM_SEEK_SET, NULL) == S_OK);

        BYTE out[24];
        CHECK(pv_from_stm(stm2, out) == S_OK && get_u16(out) == 19 && get_u32(out + 8) == 0x13572468u);
        CHECK(pv_clear(out) == S_OK);

        UINT64 got64 = 0;
        CHECK(pv_from_stm(stm2, out) == S_OK && get_u16(out) == 20);
        memcpy(&got64, out + 8, 8);
        CHECK(got64 == 0x1122334455667788ULL);
        CHECK(pv_clear(out) == S_OK);

        CHECK(pv_from_stm(stm2, out) == S_OK && get_u16(out) == 8);
        WCHAR *got_bstr = get_ptr(out + 8);
        CHECK(got_bstr && sys_blen(got_bstr) == 6 && wcscmp(got_bstr, L"mf!") == 0);
        CHECK(pv_clear(out) == S_OK);

        CHECK(pv_from_stm(stm2, out) == S_OK && get_u16(out) == 30);
        char *got_a = get_ptr(out + 8);
        CHECK(got_a && strcmp(got_a, "hello") == 0);
        CHECK(pv_clear(out) == S_OK);

        CHECK(pv_from_stm(stm2, out) == S_OK && get_u16(out) == 31);
        WCHAR *got_w = get_ptr(out + 8);
        CHECK(got_w && wcscmp(got_w, L"wide") == 0);
        CHECK(pv_clear(out) == S_OK);

        CHECK(pv_from_stm(stm2, out) == S_OK && get_u16(out) == 0x1011 && get_u32(out + 8) == 4);
        BYTE *got_vec = get_ptr(out + 16);
        CHECK(got_vec && memcmp(got_vec, blob_data, 4) == 0);
        CHECK(pv_clear(out) == S_OK);

        CHECK(pv_from_stm(stm2, out) == S_OK && get_u16(out) == 72);
        GUID *got_g = get_ptr(out + 8);
        CHECK(got_g && memcmp(got_g, &AM_ARGB32_G, 16) == 0);
        CHECK(pv_clear(out) == S_OK);

        // Odd byte count for VT_LPWSTR -> MF_E_INVALIDFORMAT (0xC00D36BB).
        BYTE bad[6];
        put_u16(bad, 31);
        put_u32(bad + 2, 5);
        IStream *bad_stm = NULL;
        CHECK(make_memstm(bad, 6, FALSE, &bad_stm) == S_OK && bad_stm);
        CHECK(pv_from_stm(bad_stm, out) == (HRESULT)0xC00D36BBL);
        IStream_Release(bad_stm);
        IStream_Release(stm2);
        IStream_Release(stm);
    }

    puts("PASS zero_mfplat_retail");
    return 0;
}
