// Dynamic Win64 guest test for verified mfplat.dll exports:
//   MFGetPlatformVersion, MFGetRandomNumber,
//   CreatePropVariant, CopyPropVariant, DestroyPropVariant,
//   MFGetConfigurationDWORD, MFGetConfigurationString,
//   MFGetConfigurationStore, MFGetConfigurationPolicy.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <winreg.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

typedef HRESULT (WINAPI *PfnMFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PfnMFShutdown)(void);
typedef DWORD   (WINAPI *PfnMFGetPlatformVersion)(void);
typedef HRESULT (WINAPI *PfnMFGetRandomNumber)(BYTE *, UINT32);
typedef HRESULT (WINAPI *PfnCreatePropVariant)(void *, WORD, const void *, ULONG);
typedef HRESULT (WINAPI *PfnCopyPropVariant)(void *, const void *, WORD);
typedef HRESULT (WINAPI *PfnDestroyPropVariant)(void *);
typedef HRESULT (WINAPI *PfnMFGetConfigurationDWORD)(DWORD, LPCWSTR, DWORD *);
typedef HRESULT (WINAPI *PfnMFGetConfigurationString)(DWORD, LPCWSTR, LPWSTR, DWORD *);
typedef HRESULT (WINAPI *PfnMFGetConfigurationStore)(DWORD, LPCWSTR, DWORD, void **);
typedef HRESULT (WINAPI *PfnMFGetConfigurationPolicy)(DWORD, LPCWSTR, LPCWSTR, void **);

typedef void   *(WINAPI *PfnCoTaskMemAlloc)(SIZE_T);
typedef void    (WINAPI *PfnSysFreeString)(WCHAR *);
typedef UINT    (WINAPI *PfnSysStringLen)(WCHAR *);

typedef LONG    (WINAPI *PfnRegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, HKEY *, DWORD *);
typedef LONG    (WINAPI *PfnRegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, HKEY *);
typedef LONG    (WINAPI *PfnRegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *PfnRegDeleteKeyW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *PfnRegCloseKey)(HKEY);

// 7-slot retail configuration store COM vtable verified in mfplat.dll.
typedef struct ConfigStoreVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetValue)(void *, LPCWSTR, void *);
    HRESULT (STDMETHODCALLTYPE *SetValue)(void *, LPCWSTR, const void *);
    HRESULT (STDMETHODCALLTYPE *GetCount)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetNameAt)(void *, DWORD, WCHAR **);
} ConfigStoreVtbl;
typedef struct { const ConfigStoreVtbl *lpVtbl; } ConfigStoreObj;

// Minimal guest-implemented IUnknown to test validated guest AddRef/Release callbacks.
typedef struct GuestUnkVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
} GuestUnkVtbl;

typedef struct GuestUnk {
    const GuestUnkVtbl *lpVtbl;
    LONG refs;
    LONG addrefs;
    LONG releases;
} GuestUnk;

static HRESULT STDMETHODCALLTYPE guest_unk_qi(void *self, const GUID *riid, void **ppv) {
    (void)self;
    (void)riid;
    if (ppv) *ppv = NULL;
    return (HRESULT)0x80004002L;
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

static const GuestUnkVtbl g_guest_unk_vtbl = {
    guest_unk_qi,
    guest_unk_addref,
    guest_unk_release,
};

#define HR_OK              ((HRESULT)0x00000000L)
#define HR_NOINTERFACE     ((HRESULT)0x80004002L)
#define HR_POINTER         ((HRESULT)0x80004003L)
#define HR_FAIL            ((HRESULT)0x80004005L)
#define HR_INVALIDARG      ((HRESULT)0x80070057L)
#define HR_INSUFFICIENT    ((HRESULT)0x8007007AL)
#define HR_FILE_NOT_FOUND  ((HRESULT)0x80070002L)
#define HR_PROP_NOT_FOUND  ((HRESULT)0xC00D36BCL)
#define HR_INVALIDTYPE     ((HRESULT)0xC00D36BDL)
#define HR_VEC_NOT_ALLOWED ((HRESULT)0xC00D36EBL)

#define VT_EMPTY_C    0u
#define VT_I4_C       3u
#define VT_R8_C       5u
#define VT_BSTR_C     8u
#define VT_BOOL_C     11u
#define VT_UNKNOWN_C  13u
#define VT_UI4_C      19u
#define VT_I8_C       20u
#define VT_LPSTR_C    30u
#define VT_LPWSTR_C   31u
#define VT_BLOB_C     65u
#define VT_CLSID_C    72u
#define VT_VEC_UI1_C  0x1011u
#define VT_VEC_BLOB_C 0x1041u

static void put_u16(BYTE *p, WORD v) { memcpy(p, &v, 2); }
static void put_u32(BYTE *p, DWORD v) { memcpy(p, &v, 4); }
static void put_ptr(BYTE *p, const void *v) { memcpy(p, &v, sizeof(v)); }
static WORD get_u16(const BYTE *p) { WORD v = 0; memcpy(&v, p, 2); return v; }
static DWORD get_u32(const BYTE *p) { DWORD v = 0; memcpy(&v, p, 4); return v; }
static INT64 get_i64(const BYTE *p) { INT64 v = 0; memcpy(&v, p, 8); return v; }
static void *get_ptr(const BYTE *p) { void *v = NULL; memcpy(&v, p, sizeof(v)); return v; }

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE mf  = LoadLibraryW(L"mfplat.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE aut = LoadLibraryW(L"oleaut32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 && mf && ole && aut && adv);
    CHECK(is_port_builtin(k32) && is_port_builtin(mf));

    PfnMFStartup mf_startup = (PfnMFStartup)(void *)GetProcAddress(mf, "MFStartup");
    PfnMFShutdown mf_shutdown = (PfnMFShutdown)(void *)GetProcAddress(mf, "MFShutdown");
    PfnMFGetPlatformVersion get_plat_ver = (PfnMFGetPlatformVersion)(void *)GetProcAddress(mf, "MFGetPlatformVersion");
    PfnMFGetRandomNumber get_random = (PfnMFGetRandomNumber)(void *)GetProcAddress(mf, "MFGetRandomNumber");
    PfnCreatePropVariant create_pv = (PfnCreatePropVariant)(void *)GetProcAddress(mf, "CreatePropVariant");
    PfnCopyPropVariant copy_pv = (PfnCopyPropVariant)(void *)GetProcAddress(mf, "CopyPropVariant");
    PfnDestroyPropVariant destroy_pv = (PfnDestroyPropVariant)(void *)GetProcAddress(mf, "DestroyPropVariant");
    PfnMFGetConfigurationDWORD get_cfg_dw = (PfnMFGetConfigurationDWORD)(void *)GetProcAddress(mf, "MFGetConfigurationDWORD");
    PfnMFGetConfigurationString get_cfg_str = (PfnMFGetConfigurationString)(void *)GetProcAddress(mf, "MFGetConfigurationString");
    PfnMFGetConfigurationStore get_cfg_store = (PfnMFGetConfigurationStore)(void *)GetProcAddress(mf, "MFGetConfigurationStore");
    PfnMFGetConfigurationPolicy get_cfg_pol = (PfnMFGetConfigurationPolicy)(void *)GetProcAddress(mf, "MFGetConfigurationPolicy");

    PfnCoTaskMemAlloc co_alloc = (PfnCoTaskMemAlloc)(void *)GetProcAddress(ole, "CoTaskMemAlloc");
    PfnSysFreeString sys_free = (PfnSysFreeString)(void *)GetProcAddress(aut, "SysFreeString");
    PfnSysStringLen sys_len = (PfnSysStringLen)(void *)GetProcAddress(aut, "SysStringLen");

    PfnRegCreateKeyExW reg_create = (PfnRegCreateKeyExW)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    PfnRegOpenKeyExW reg_open = (PfnRegOpenKeyExW)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    PfnRegSetValueExW reg_set = (PfnRegSetValueExW)(void *)GetProcAddress(adv, "RegSetValueExW");
    PfnRegDeleteKeyW reg_del_key = (PfnRegDeleteKeyW)(void *)GetProcAddress(adv, "RegDeleteKeyW");
    PfnRegCloseKey reg_close = (PfnRegCloseKey)(void *)GetProcAddress(adv, "RegCloseKey");

    CHECK(mf_startup && mf_shutdown && get_plat_ver && get_random);
    CHECK(create_pv && copy_pv && destroy_pv);
    CHECK(get_cfg_dw && get_cfg_str && get_cfg_store && get_cfg_pol);
    CHECK(co_alloc && sys_free && sys_len);
    CHECK(reg_create && reg_open && reg_set && reg_del_key && reg_close);

    // 1. MFGetPlatformVersion tracks MFStartup version and survives MFShutdown.
    CHECK(get_plat_ver() == 0);
    CHECK(mf_startup(0x00020070u, 1u) == HR_OK);
    CHECK(get_plat_ver() == 0x00020070u);
    CHECK(mf_startup(0x00010070u, 1u) == HR_OK);
    CHECK(get_plat_ver() == 0x00010070u);
    CHECK(mf_shutdown() == HR_OK);
    CHECK(mf_shutdown() == HR_OK);
    CHECK(get_plat_ver() == 0x00010070u);

    // 2. MFGetRandomNumber validation and positive CSPRNG output.
    {
        BYTE r1[32] = {0};
        BYTE r2[32] = {0};
        CHECK(get_random(NULL, 16) == HR_INVALIDARG);
        CHECK(get_random(r1, 0) == HR_INVALIDARG);
        CHECK(get_random(r1, 32) == HR_OK);
        CHECK(get_random(r2, 32) == HR_OK);
        int any_nz = 0;
        for (int i = 0; i < 32; i++) {
            if (r1[i] != 0) any_nz = 1;
        }
        CHECK(any_nz);
        CHECK(memcmp(r1, r2, 32) != 0);
    }

    // 3. CreatePropVariant / CopyPropVariant / DestroyPropVariant (unaligned buffers).
    {
        BYTE raw_a[27] = {0};
        BYTE raw_b[27] = {0};
        BYTE *pv_a = raw_a + 1;
        BYTE *pv_b = raw_b + 1;

        // VT_EMPTY
        CHECK(create_pv(pv_a, VT_EMPTY_C, NULL, 0) == HR_OK);
        CHECK(get_u16(pv_a) == VT_EMPTY_C);
        CHECK(destroy_pv(pv_a) == HR_OK);

        // VT_UI4 + CopyPropVariant (same, self-copy error, coercing to VT_I8 and VT_LPWSTR)
        DWORD num = 0x00123456u;
        CHECK(create_pv(pv_a, VT_UI4_C, &num, sizeof(num)) == HR_OK);
        CHECK(get_u16(pv_a) == VT_UI4_C && get_u32(pv_a + 8) == num);

        CHECK(copy_pv(NULL, pv_a, VT_UI4_C) == HR_INVALIDARG);
        CHECK(copy_pv(pv_a, pv_a, VT_UI4_C) == HR_POINTER);

        CHECK(copy_pv(pv_b, pv_a, VT_UI4_C) == HR_OK);
        CHECK(get_u16(pv_b) == VT_UI4_C && get_u32(pv_b + 8) == num);
        CHECK(destroy_pv(pv_b) == HR_OK);

        CHECK(copy_pv(pv_b, pv_a, VT_I8_C) == HR_OK);
        CHECK(get_u16(pv_b) == VT_I8_C && get_i64(pv_b + 8) == (INT64)num);
        CHECK(destroy_pv(pv_b) == HR_OK);

        CHECK(copy_pv(pv_b, pv_a, VT_LPWSTR_C) == HR_OK);
        CHECK(get_u16(pv_b) == VT_LPWSTR_C);
        WCHAR *num_w = (WCHAR *)get_ptr(pv_b + 8);
        CHECK(num_w && wcscmp(num_w, L"1193046") == 0);
        CHECK(destroy_pv(pv_b) == HR_OK);
        CHECK(destroy_pv(pv_a) == HR_OK);

        // VT_BOOL normalization
        BYTE b_true[2] = {0, 1};
        BYTE b_false[2] = {0, 0};
        CHECK(create_pv(pv_a, VT_BOOL_C, b_true, 2) == HR_OK);
        CHECK(get_u16(pv_a) == VT_BOOL_C && get_u16(pv_a + 8) == 0xFFFFu);
        CHECK(destroy_pv(pv_a) == HR_OK);
        CHECK(create_pv(pv_a, VT_BOOL_C, b_false, 2) == HR_OK);
        CHECK(get_u16(pv_a) == VT_BOOL_C && get_u16(pv_a + 8) == 0u);
        CHECK(destroy_pv(pv_a) == HR_OK);

        // VT_LPSTR -> VT_LPWSTR, CopyPropVariant -> VT_BSTR
        const char ansi[] = "var54";
        CHECK(create_pv(pv_a, VT_LPSTR_C, ansi, (ULONG)sizeof(ansi)) == HR_OK);
        CHECK(get_u16(pv_a) == VT_LPWSTR_C);
        WCHAR *w1 = (WCHAR *)get_ptr(pv_a + 8);
        CHECK(w1 && wcscmp(w1, L"var54") == 0);
        CHECK(copy_pv(pv_b, pv_a, VT_BSTR_C) == HR_OK);
        CHECK(get_u16(pv_b) == VT_BSTR_C);
        WCHAR *bstr = (WCHAR *)get_ptr(pv_b + 8);
        CHECK(bstr && sys_len(bstr) == 5 && wcscmp(bstr, L"var54") == 0);
        CHECK(destroy_pv(pv_b) == HR_OK);
        CHECK(destroy_pv(pv_a) == HR_OK);

        // VT_BSTR input normalizes to VT_LPWSTR; unterminated VT_LPWSTR fails cleanly
        const WCHAR wide_ok[] = L"ok";
        CHECK(create_pv(pv_a, VT_BSTR_C, wide_ok, (ULONG)sizeof(wide_ok)) == HR_OK);
        CHECK(get_u16(pv_a) == VT_LPWSTR_C);
        CHECK(destroy_pv(pv_a) == HR_OK);
        const WCHAR wide_no_nul[2] = {L'a', L'b'};
        CHECK(create_pv(pv_a, VT_LPWSTR_C, wide_no_nul, (ULONG)sizeof(wide_no_nul)) == HR_INSUFFICIENT);
        CHECK(get_u16(pv_a) == VT_EMPTY_C);

        // VT_BLOB & VT_CLSID
        const BYTE blob[4] = {0x11, 0x22, 0x33, 0x44};
        CHECK(create_pv(pv_a, VT_BLOB_C, blob, 4) == HR_OK);
        CHECK(get_u16(pv_a) == VT_BLOB_C && get_u32(pv_a + 8) == 4);
        BYTE *bptr = (BYTE *)get_ptr(pv_a + 16);
        CHECK(bptr && memcmp(bptr, blob, 4) == 0);
        CHECK(copy_pv(pv_b, pv_a, VT_BLOB_C) == HR_OK);
        BYTE *bptr2 = (BYTE *)get_ptr(pv_b + 16);
        CHECK(bptr2 && bptr2 != bptr && memcmp(bptr2, blob, 4) == 0);
        CHECK(destroy_pv(pv_b) == HR_OK);
        CHECK(destroy_pv(pv_a) == HR_OK);

        const BYTE clsid[16] = {1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16};
        CHECK(create_pv(pv_a, VT_CLSID_C, clsid, 16) == HR_OK);
        BYTE *gptr = (BYTE *)get_ptr(pv_a + 8);
        CHECK(gptr && memcmp(gptr, clsid, 16) == 0);
        CHECK(destroy_pv(pv_a) == HR_OK);

        // Rejected types
        CHECK(create_pv(pv_a, VT_VEC_UI1_C, blob, 4) == HR_VEC_NOT_ALLOWED);
        CHECK(create_pv(pv_a, VT_R8_C, clsid, 8) == HR_INVALIDARG);

        // VT_VECTOR | VT_BLOB (0x1041) copy and destroy
        BYTE *vec_elems = (BYTE *)co_alloc(16);
        BYTE *inner = (BYTE *)co_alloc(3);
        CHECK(vec_elems && inner);
        inner[0] = 7; inner[1] = 8; inner[2] = 9;
        memset(vec_elems, 0, 16);
        put_u32(vec_elems, 3);
        put_ptr(vec_elems + 8, inner);
        memset(pv_a, 0, 24);
        put_u16(pv_a, VT_VEC_BLOB_C);
        put_u32(pv_a + 8, 1);
        put_ptr(pv_a + 16, vec_elems);
        CHECK(copy_pv(pv_b, pv_a, VT_VEC_BLOB_C) == HR_OK);
        CHECK(get_u16(pv_b) == VT_VEC_BLOB_C && get_u32(pv_b + 8) == 1);
        BYTE *vec_elems2 = (BYTE *)get_ptr(pv_b + 16);
        CHECK(vec_elems2 && vec_elems2 != vec_elems && get_u32(vec_elems2) == 3);
        BYTE *inner2 = (BYTE *)get_ptr(vec_elems2 + 8);
        CHECK(inner2 && inner2 != inner && memcmp(inner2, inner, 3) == 0);
        CHECK(destroy_pv(pv_b) == HR_OK);
        CHECK(destroy_pv(pv_a) == HR_OK);

        // Guest COM object validated AddRef/Release callbacks via VT_UNKNOWN
        GuestUnk unk = { &g_guest_unk_vtbl, 1, 0, 0 };
        void *punk = &unk;
        CHECK(create_pv(pv_a, VT_UNKNOWN_C, &punk, sizeof(punk)) == HR_OK);
        CHECK(unk.refs == 2 && unk.addrefs == 1 && unk.releases == 0);
        CHECK(copy_pv(pv_b, pv_a, VT_UNKNOWN_C) == HR_OK);
        CHECK(unk.refs == 3 && unk.addrefs == 2 && unk.releases == 0);
        CHECK(destroy_pv(pv_b) == HR_OK);
        CHECK(unk.refs == 2 && unk.releases == 1);
        CHECK(destroy_pv(pv_a) == HR_OK);
        CHECK(unk.refs == 1 && unk.releases == 2);

        // Corrupted COM pointer rejected safely
        uintptr_t bogus = 0x1234;
        CHECK(create_pv(pv_a, VT_UNKNOWN_C, &bogus, sizeof(bogus)) == HR_POINTER);
        CHECK(get_u16(pv_a) == VT_EMPTY_C);
    }

    // 4. MFGetConfigurationStore / DWORD / String / Policy (HKCU, cleaned up after).
    {
        const WCHAR sub[] = L"_zero_var54_cfg";
        ConfigStoreObj *store = NULL;
        CHECK(get_cfg_store(1u, sub, 1u, (void **)&store) == HR_OK && store);

        // QueryInterface returns E_NOINTERFACE and nulls ppv.
        void *qi_out = store;
        GUID dummy_iid = {0};
        CHECK(store->lpVtbl->QueryInterface(store, &dummy_iid, &qi_out) == HR_NOINTERFACE);
        CHECK(qi_out == NULL);

        // Write DWORD (VT_I4) and string (VT_LPWSTR) via store->SetValue.
        BYTE pv[24] = {0};
        DWORD dw_val = 0x1357u;
        CHECK(create_pv(pv, VT_I4_C, &dw_val, sizeof(dw_val)) == HR_OK);
        CHECK(store->lpVtbl->SetValue(store, L"Port", pv) == HR_OK);
        CHECK(destroy_pv(pv) == HR_OK);

        const WCHAR label_val[] = L"mf_cfg_ok";
        CHECK(create_pv(pv, VT_LPWSTR_C, label_val, (ULONG)sizeof(label_val)) == HR_OK);
        CHECK(store->lpVtbl->SetValue(store, L"Mode", pv) == HR_OK);
        CHECK(destroy_pv(pv) == HR_OK);

        // Unsupported SetValue type -> MF_E_INVALIDTYPE
        CHECK(create_pv(pv, VT_UI4_C, &dw_val, sizeof(dw_val)) == HR_OK);
        CHECK(store->lpVtbl->SetValue(store, L"BadType", pv) == HR_INVALIDTYPE);
        CHECK(destroy_pv(pv) == HR_OK);

        // Read back via MFGetConfigurationDWORD and MFGetConfigurationString.
        DWORD got_dw = 0xFFFFFFFFu;
        CHECK(get_cfg_dw(1u, L"_zero_var54_cfg\\Port", &got_dw) == HR_OK);
        CHECK(got_dw == 0x1357u);
        got_dw = 0xFFFFFFFFu;
        CHECK(get_cfg_dw(1u, L"_zero_var54_cfg\\", &got_dw) == HR_OK && got_dw == 0u);
        CHECK(get_cfg_dw(1u, L"_zero_var54_cfg\\Missing", &got_dw) == HR_FAIL);

        DWORD cch = 0;
        CHECK(get_cfg_str(1u, L"_zero_var54_cfg\\Mode", NULL, &cch) == HR_OK);
        CHECK(cch == 10u);
        WCHAR str_buf[16] = {0};
        CHECK(get_cfg_str(1u, L"_zero_var54_cfg\\Mode", str_buf, &cch) == HR_OK);
        CHECK(cch == 10u && wcscmp(str_buf, L"mf_cfg_ok") == 0);

        // Enumerate and read via store COM vtable.
        DWORD count = 0;
        CHECK(store->lpVtbl->GetCount(store, &count) == HR_OK && count == 2u);
        int saw_port = 0, saw_mode = 0;
        for (DWORD i = 0; i < count; i++) {
            WCHAR *nm = NULL;
            CHECK(store->lpVtbl->GetNameAt(store, i, &nm) == HR_OK && nm);
            if (wcscmp(nm, L"Port") == 0) saw_port = 1;
            if (wcscmp(nm, L"Mode") == 0) saw_mode = 1;
            sys_free(nm);
        }
        CHECK(saw_port && saw_mode);

        CHECK(store->lpVtbl->GetValue(store, L"Port", pv) == HR_OK);
        CHECK(get_u16(pv) == VT_I4_C && get_u32(pv + 8) == 0x1357u);
        CHECK(destroy_pv(pv) == HR_OK);

        CHECK(store->lpVtbl->GetValue(store, L"Mode", pv) == HR_OK);
        CHECK(get_u16(pv) == VT_LPWSTR_C);
        WCHAR *got_mode = (WCHAR *)get_ptr(pv + 8);
        CHECK(got_mode && wcscmp(got_mode, L"mf_cfg_ok") == 0);
        CHECK(destroy_pv(pv) == HR_OK);

        CHECK(store->lpVtbl->GetValue(store, L"NoSuchVal", pv) == HR_PROP_NOT_FOUND);

        // Delete value via SetValue(VT_EMPTY)
        memset(pv, 0, sizeof(pv));
        CHECK(store->lpVtbl->SetValue(store, L"Port", pv) == HR_OK);
        CHECK(store->lpVtbl->GetCount(store, &count) == HR_OK && count == 1u);

        CHECK(store->lpVtbl->AddRef(store) == 2u);
        CHECK(store->lpVtbl->Release(store) == 1u);
        CHECK(store->lpVtbl->Release(store) == 0u);

        // Clean up config test key.
        HKEY hparent = NULL;
        if (reg_open(HKEY_CURRENT_USER, L"SOFTWARE\\Microsoft\\Windows Media Foundation", 0, KEY_ALL_ACCESS, &hparent) == 0) {
            reg_del_key(hparent, sub);
            reg_close(hparent);
        }

        // MFGetConfigurationPolicy: missing -> FILE_NOT_FOUND, enabled==1 -> active store, enabled==0 -> closed store.
        const WCHAR pol_sub[] = L"_zero_var54_pol";
        ConfigStoreObj *pstore = NULL;
        CHECK(get_cfg_pol(1u, pol_sub, L"Enabled", (void **)&pstore) == HR_FILE_NOT_FOUND);
        CHECK(pstore == NULL);

        HKEY hpol = NULL;
        DWORD disp = 0;
        CHECK(reg_create(
            HKEY_CURRENT_USER,
            L"SOFTWARE\\Policies\\Microsoft\\Windows Media Foundation\\_zero_var54_pol",
            0, NULL, 0, KEY_ALL_ACCESS, NULL, &hpol, &disp) == 0 && hpol);
        DWORD one = 1u, zero = 0u, quota = 77u;
        CHECK(reg_set(hpol, L"Enabled", 0, REG_DWORD, (const BYTE *)&one, 4) == 0);
        CHECK(reg_set(hpol, L"Disabled", 0, REG_DWORD, (const BYTE *)&zero, 4) == 0);
        CHECK(reg_set(hpol, L"Quota", 0, REG_DWORD, (const BYTE *)&quota, 4) == 0);
        reg_close(hpol);

        CHECK(get_cfg_pol(1u, pol_sub, L"Enabled", (void **)&pstore) == HR_OK && pstore);
        CHECK(pstore->lpVtbl->GetValue(pstore, L"Quota", pv) == HR_OK);
        CHECK(get_u16(pv) == VT_I4_C && get_u32(pv + 8) == 77u);
        CHECK(destroy_pv(pv) == HR_OK);
        CHECK(pstore->lpVtbl->Release(pstore) == 0u);

        ConfigStoreObj *dstore = NULL;
        CHECK(get_cfg_pol(1u, pol_sub, L"Disabled", (void **)&dstore) == HR_OK && dstore);
        CHECK(dstore->lpVtbl->GetValue(dstore, L"Quota", pv) == HR_FAIL);
        CHECK(dstore->lpVtbl->Release(dstore) == 0u);

        HKEY hpol_root = NULL;
        if (reg_open(HKEY_CURRENT_USER, L"SOFTWARE\\Policies\\Microsoft\\Windows Media Foundation", 0, KEY_ALL_ACCESS, &hpol_root) == 0) {
            reg_del_key(hpol_root, pol_sub);
            reg_close(hpol_root);
        }
    }

    puts("PASS zero_var54");
    return 0;
}
