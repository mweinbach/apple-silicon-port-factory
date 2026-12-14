// Dynamic Win64 guest test for verified guest-local combase.dll exports:
//   InternalMarshalObjRef         (Win10 10.0.10240 #412, RVA 0xccfe0)
//   InternalFillLocalOXIDInfo     (Win10 10.0.10240 #400, RVA 0xac360)
//   InternalCompleteObjRef        (Win10 10.0.10240 #396, RVA 0xace30)
//   InternalUnmarshalObjRef       (Win10 10.0.10240 #423, RVA 0x152ed0)
//   InternalReleaseMarshalObjRef  (Win10 10.0.10240 #416, RVA 0xc4650)
//   InternalFreeObjRef            (Win10 10.0.10240 #401, RVA 0xcd5b0)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define G_GUARD_STRIDE              0x4000u
#define G_COINIT_MTA                0x0u
#define G_COINIT_STA                0x2u
#define G_MSHCTX_LOCAL              0u
#define G_MSHCTX_DIFFERENTMACHINE   2u
#define G_MSHCTX_INPROC             3u
#define G_MSHLFLAGS_NORMAL          0u
#define G_MSHLFLAGS_TABLESTRONG     1u
#define G_MSHLFLAGS_TABLEWEAK       2u
#define G_MSHLFLAGS_NOPING          4u

#define G_OBJREF_SIGNATURE          0x574f454du
#define G_OBJREF_STANDARD           1u
#define G_OBJREF_CUSTOM             4u
#define G_SORF_NOPING               0x1000u
#define G_NORMAL_EXT_REFS           5u
#define G_OXIDF_MTASERVER           0x01000000u
#define G_OXIDF_STASERVER           0x02000000u

#define G_S_OK                      ((HRESULT)0x00000000L)
#define G_E_INVALIDARG              ((HRESULT)0x80070057L)
#define G_E_POINTER                 ((HRESULT)0x80004003L)
#define G_E_NOINTERFACE             ((HRESULT)0x80004002L)
#define G_CO_E_NOT_SUPPORTED        ((HRESULT)0x80004021L)
#define G_CO_E_NOTINITIALIZED       ((HRESULT)0x800401f0L)
#define G_CO_E_OBJNOTCONNECTED      ((HRESULT)0x800401fdL)
#define G_RPC_E_WRONG_THREAD        ((HRESULT)0x8001010eL)
#define G_RPC_E_INVALID_OBJREF      ((HRESULT)0x8001011dL)

typedef struct G_STDOBJREF {
    DWORD flags;
    DWORD cPublicRefs;
    uint64_t oxid;
    uint64_t oid;
    GUID ipid;
} G_STDOBJREF;

typedef struct G_OBJREF {
    DWORD signature;
    DWORD flags;
    GUID iid;
    G_STDOBJREF std;
    uint64_t oxid_entry;
    uint8_t tail[16];
} G_OBJREF;

typedef struct G_DUALSTRINGARRAY {
    uint16_t wNumEntries;
    uint16_t wSecurityOffset;
    uint16_t aStringArray[1];
} G_DUALSTRINGARRAY;

typedef struct G_OXID_INFO {
    DWORD dwTid;
    DWORD dwPid;
    DWORD dwAuthnHint;
    uint16_t wMajorVersion;
    uint16_t wMinorVersion;
    GUID ipidRemUnknown;
    DWORD dwFlags;
    DWORD dwReservedPad;
    G_DUALSTRINGARRAY *psa;
    GUID guidProcessIdentifier;
} G_OXID_INFO;

_Static_assert(sizeof(GUID) == 16, "Win64 GUID size");
_Static_assert(sizeof(G_STDOBJREF) == 0x28, "Win64 tagSTDOBJREF size");
_Static_assert(offsetof(G_STDOBJREF, oxid) == 0x08, "tagSTDOBJREF.oxid offset");
_Static_assert(offsetof(G_STDOBJREF, ipid) == 0x18, "tagSTDOBJREF.ipid offset");
_Static_assert(sizeof(G_OBJREF) == 0x58, "Win64 in-memory tagOBJREF size");
_Static_assert(offsetof(G_OBJREF, iid) == 0x08, "tagOBJREF.iid offset");
_Static_assert(offsetof(G_OBJREF, std) == 0x18, "tagOBJREF.std offset");
_Static_assert(offsetof(G_OBJREF, oxid_entry) == 0x40, "tagOBJREF.oxid_entry offset");
_Static_assert(sizeof(G_OXID_INFO) == 0x40, "Win10 tagOXID_INFO size");
_Static_assert(offsetof(G_OXID_INFO, psa) == 0x28, "tagOXID_INFO.psa offset");
_Static_assert(offsetof(G_OXID_INFO, guidProcessIdentifier) == 0x30, "tagOXID_INFO.guidProcessIdentifier offset");

typedef HRESULT (WINAPI *fn_InternalMarshalObjRef)(
    void *, const GUID *, void *, DWORD, DWORD, void *);
typedef HRESULT (WINAPI *fn_InternalFillLocalOXIDInfo)(const void *, void *);
typedef HRESULT (WINAPI *fn_InternalCompleteObjRef)(void *, const void *, const GUID *, BOOL *);
typedef HRESULT (WINAPI *fn_InternalUnmarshalObjRef)(void *, void **, BOOL);
typedef HRESULT (WINAPI *fn_InternalReleaseMarshalObjRef)(void *);
typedef void (WINAPI *fn_InternalFreeObjRef)(void *);

typedef HRESULT (WINAPI *fn_InternalRegisterWindowPropInterface)(
    HWND, const void *, const void *, BOOL, uint64_t *);
typedef HRESULT (WINAPI *fn_InternalGetWindowPropInterface)(
    HWND, uint64_t, BOOL, void *, void *);
typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *, DWORD);
typedef void (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_CoDisconnectObject)(void *, DWORD);
typedef HRESULT (WINAPI *fn_CoGetProcessIdentifier)(GUID *);
typedef HRESULT (WINAPI *fn_CreateStreamOnHGlobal)(HGLOBAL, BOOL, void **);
typedef void (WINAPI *fn_CoTaskMemFree)(void *);

typedef ATOM (WINAPI *fn_RegisterClassExW)(const WNDCLASSEXW *);
typedef HWND (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef ULONG (WINAPI *fn_IUnknown_Release)(void *);

static const GUID G_IID_IUNKNOWN = {
    0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_AGILE = {
    0x94ea2b94, 0xe9cc, 0x49e0, { 0xc0, 0xff, 0xee, 0x64, 0xca, 0x8f, 0x5b, 0x90 }
};
static const GUID G_IID_NOMARSHAL = {
    0xecc8691b, 0xc1db, 0x4dc0, { 0x85, 0x5e, 0x65, 0xf6, 0xc5, 0x51, 0xaf, 0x49 }
};
static const GUID G_IID_CUSTOM = {
    0x12401240, 0xaaaa, 0x4bbb, { 0x8c, 0xcc, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55 }
};
static const GUID G_IID_UNSUPPORTED = {
    0x12401240, 0xffff, 0x4eee, { 0x8d, 0xdd, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44 }
};
static const GUID G_GUID_ZERO = { 0, 0, 0, { 0, 0, 0, 0, 0, 0, 0, 0 } };

static fn_InternalMarshalObjRef g_pMarshalObjRef = NULL;
static fn_InternalReleaseMarshalObjRef g_pReleaseMarshalObjRef = NULL;
static fn_InternalFreeObjRef g_pFreeObjRef = NULL;
static fn_DefWindowProcW g_pDefWindowProcW = NULL;

typedef struct GuestObj GuestObj;
typedef struct GuestObjVtbl {
    HRESULT (WINAPI *QueryInterface)(GuestObj *, const GUID *, void **);
    ULONG (WINAPI *AddRef)(GuestObj *);
    ULONG (WINAPI *Release)(GuestObj *);
} GuestObjVtbl;

struct GuestObj {
    const GuestObjVtbl *lpVtbl;
    volatile LONG refs;
    volatile LONG qi_hits;
    BOOL agile;
    BOOL no_marshal;
    void *reenter_release_objref;
    HRESULT reenter_release_hr;
    void *protect_page_on_qi;
    BOOL protect_done;
    void *reenter_marshal_on_release;
    HRESULT reenter_marshal_hr;
};

static HRESULT WINAPI go_qi(GuestObj *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_POINTER;
    InterlockedIncrement(&self->qi_hits);

    if (memcmp(riid, &G_IID_CUSTOM, sizeof(GUID)) == 0) {
        void *re_ref = self->reenter_release_objref;
        if (re_ref != NULL) {
            self->reenter_release_objref = NULL;
            self->reenter_release_hr = g_pReleaseMarshalObjRef(re_ref);
        }
        void *prot = self->protect_page_on_qi;
        if (prot != NULL) {
            self->protect_page_on_qi = NULL;
            DWORD old_p = 0u;
            self->protect_done = VirtualProtect(prot, G_GUARD_STRIDE, PAGE_NOACCESS, &old_p);
        }
    }

    if (memcmp(riid, &G_IID_IUNKNOWN, sizeof(GUID)) == 0 ||
        memcmp(riid, &G_IID_CUSTOM, sizeof(GUID)) == 0 ||
        (self->agile && memcmp(riid, &G_IID_AGILE, sizeof(GUID)) == 0) ||
        (self->no_marshal && memcmp(riid, &G_IID_NOMARSHAL, sizeof(GUID)) == 0)) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI go_addref(GuestObj *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI go_release(GuestObj *self) {
    void *other = self->reenter_marshal_on_release;
    if (other != NULL) {
        self->reenter_marshal_on_release = NULL;
        G_OBJREF tmp;
        memset(&tmp, 0, sizeof(tmp));
        HRESULT hr = g_pMarshalObjRef(
            &tmp, &G_IID_IUNKNOWN, other, G_MSHLFLAGS_NORMAL, G_MSHCTX_LOCAL, NULL);
        if (hr == G_S_OK) {
            (void)g_pReleaseMarshalObjRef(&tmp);
            g_pFreeObjRef(&tmp);
        }
        self->reenter_marshal_hr = hr;
    }
    return (ULONG)InterlockedDecrement(&self->refs);
}

static const GuestObjVtbl g_obj_vtbl = { go_qi, go_addref, go_release };

static ULONG call_release(void *obj) {
    void **vtbl = *(void ***)obj;
    fn_IUnknown_Release rel = (fn_IUnknown_Release)vtbl[2];
    return rel(obj);
}

static LRESULT CALLBACK test_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_pDefWindowProcW ? g_pDefWindowProcW(hwnd, msg, wp, lp) : 0;
}

typedef struct WorkerArgs {
    fn_CoInitializeEx pCoInitializeEx;
    fn_CoUninitialize pCoUninitialize;
    fn_InternalCompleteObjRef pComplete;
    fn_InternalUnmarshalObjRef pUnmarshal;
    fn_InternalReleaseMarshalObjRef pRelease;
    fn_InternalFreeObjRef pFree;
    G_STDOBJREF apt_std;
    G_OXID_INFO apt_oxid;
    G_STDOBJREF ag_std;
    G_OXID_INFO ag_oxid;
    BOOL apt_local;
    BOOL ag_local;
    HRESULT apt_unmarshal_hr;
    HRESULT apt_release_hr;
    HRESULT ag_unmarshal_hr;
    void *ag_out;
} WorkerArgs;

static DWORD WINAPI cross_sta_worker(LPVOID param) {
    WorkerArgs *a = (WorkerArgs *)param;
    if (a->pCoInitializeEx(NULL, G_COINIT_STA) != G_S_OK) return 1;

    G_OBJREF ref_apt;
    memset(&ref_apt, 0, sizeof(ref_apt));
    ref_apt.std = a->apt_std;
    a->apt_local = TRUE;
    if (a->pComplete(&ref_apt, &a->apt_oxid, &G_IID_CUSTOM, &a->apt_local) != G_S_OK) {
        a->pCoUninitialize();
        return 2;
    }
    void *out1 = (void *)(uintptr_t)0x9999;
    a->apt_unmarshal_hr = a->pUnmarshal(&ref_apt, &out1, FALSE);
    a->apt_release_hr = a->pRelease(&ref_apt);
    a->pFree(&ref_apt);

    G_OBJREF ref_ag;
    memset(&ref_ag, 0, sizeof(ref_ag));
    ref_ag.std = a->ag_std;
    a->ag_local = TRUE;
    if (a->pComplete(&ref_ag, &a->ag_oxid, &G_IID_CUSTOM, &a->ag_local) != G_S_OK) {
        a->pCoUninitialize();
        return 3;
    }
    a->ag_out = NULL;
    a->ag_unmarshal_hr = a->pUnmarshal(&ref_ag, &a->ag_out, FALSE);
    if (a->ag_unmarshal_hr == G_S_OK && a->ag_out != NULL) {
        call_release(a->ag_out);
    }
    a->pFree(&ref_ag);

    a->pCoUninitialize();
    return 0;
}

typedef struct MtaArgs {
    fn_CoInitializeEx pCoInitializeEx;
    fn_CoUninitialize pCoUninitialize;
    fn_InternalMarshalObjRef pMarshal;
    fn_InternalFillLocalOXIDInfo pFill;
    fn_InternalReleaseMarshalObjRef pRelease;
    fn_InternalFreeObjRef pFree;
    DWORD dw_tid;
    DWORD dw_flags;
    HRESULT hr;
} MtaArgs;

static DWORD WINAPI mta_worker(LPVOID param) {
    MtaArgs *a = (MtaArgs *)param;
    a->hr = a->pCoInitializeEx(NULL, G_COINIT_MTA);
    if (a->hr != G_S_OK) return 1;

    GuestObj mobj;
    memset(&mobj, 0, sizeof(mobj));
    mobj.lpVtbl = &g_obj_vtbl;
    mobj.refs = 1;

    G_OBJREF mref;
    G_OXID_INFO moxid;
    memset(&mref, 0, sizeof(mref));
    memset(&moxid, 0, sizeof(moxid));
    a->hr = a->pMarshal(&mref, &G_IID_IUNKNOWN, &mobj, G_MSHLFLAGS_NORMAL, G_MSHCTX_LOCAL, NULL);
    if (a->hr == G_S_OK) {
        a->hr = a->pFill(&mref, &moxid);
        if (a->hr == G_S_OK) {
            a->dw_tid = moxid.dwTid;
            a->dw_flags = moxid.dwFlags;
            if (moxid.psa != NULL) {
                HeapFree(GetProcessHeap(), 0u, moxid.psa);
            }
        }
        (void)a->pRelease(&mref);
        a->pFree(&mref);
    }
    a->pCoUninitialize();
    return (a->hr == G_S_OK && mobj.refs == 1) ? 0u : 2u;
}

int main(void) {
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(combase != NULL && ole32 != NULL && user32 != NULL);

    GET(combase, fn_InternalMarshalObjRef, InternalMarshalObjRef);
    GET(combase, fn_InternalFillLocalOXIDInfo, InternalFillLocalOXIDInfo);
    GET(combase, fn_InternalCompleteObjRef, InternalCompleteObjRef);
    GET(combase, fn_InternalUnmarshalObjRef, InternalUnmarshalObjRef);
    GET(combase, fn_InternalReleaseMarshalObjRef, InternalReleaseMarshalObjRef);
    GET(combase, fn_InternalFreeObjRef, InternalFreeObjRef);
    GET(combase, fn_InternalRegisterWindowPropInterface, InternalRegisterWindowPropInterface);
    GET(combase, fn_InternalGetWindowPropInterface, InternalGetWindowPropInterface);
    GET(combase, fn_CoInitializeEx, CoInitializeEx);
    GET(combase, fn_CoUninitialize, CoUninitialize);
    GET(combase, fn_CoDisconnectObject, CoDisconnectObject);
    GET(combase, fn_CoGetProcessIdentifier, CoGetProcessIdentifier);
    GET(ole32, fn_CreateStreamOnHGlobal, CreateStreamOnHGlobal);
    GET(ole32, fn_CoTaskMemFree, CoTaskMemFree);
    GET(user32, fn_RegisterClassExW, RegisterClassExW);
    GET(user32, fn_CreateWindowExW, CreateWindowExW);
    GET(user32, fn_DestroyWindow, DestroyWindow);
    GET(user32, fn_DefWindowProcW, DefWindowProcW);

    g_pMarshalObjRef = pInternalMarshalObjRef;
    g_pReleaseMarshalObjRef = pInternalReleaseMarshalObjRef;
    g_pFreeObjRef = pInternalFreeObjRef;
    g_pDefWindowProcW = pDefWindowProcW;

    /* 1. Pre-COM-init: CO_E_NOTINITIALIZED on marshal/complete/unmarshal/release; safe free. */
    GuestObj pre_obj;
    memset(&pre_obj, 0, sizeof(pre_obj));
    pre_obj.lpVtbl = &g_obj_vtbl;
    pre_obj.refs = 1;
    G_OBJREF pre_ref;
    G_OXID_INFO pre_oxid;
    memset(&pre_ref, 0, sizeof(pre_ref));
    memset(&pre_oxid, 0, sizeof(pre_oxid));
    BOOL pre_local = TRUE;
    void *pre_out = (void *)(uintptr_t)0x1234;
    CHECK(pInternalMarshalObjRef(
        &pre_ref, &G_IID_IUNKNOWN, &pre_obj, G_MSHLFLAGS_NORMAL, G_MSHCTX_LOCAL, NULL)
        == G_CO_E_NOTINITIALIZED);
    CHECK(pInternalCompleteObjRef(&pre_ref, &pre_oxid, &G_IID_IUNKNOWN, &pre_local)
        == G_CO_E_NOTINITIALIZED);
    CHECK(pInternalUnmarshalObjRef(&pre_ref, &pre_out, FALSE) == G_CO_E_NOTINITIALIZED);
    CHECK(pre_out == NULL);
    pre_ref.signature = G_OBJREF_SIGNATURE;
    pre_ref.flags = G_OBJREF_STANDARD;
    pre_ref.oxid_entry = 0x4f58000000001234ULL;
    CHECK(pInternalReleaseMarshalObjRef(&pre_ref) == G_CO_E_NOTINITIALIZED);
    pInternalFreeObjRef(NULL);
    memset(&pre_ref, 0, sizeof(pre_ref));
    pInternalFreeObjRef(&pre_ref);
    CHECK(pre_obj.refs == 1);

    /* Guard-page allocation at 0x4000 stride: page 0 RW, page 1 NOACCESS. */
    BYTE *guard_pages = (BYTE *)VirtualAlloc(
        NULL, G_GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pages != NULL);
    BYTE *boundary = guard_pages + G_GUARD_STRIDE;
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(boundary, G_GUARD_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    /* Register window class and initialize STA. */
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = test_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ObjRef124TestClass";
    CHECK(pRegisterClassExW(&wc) != 0);

    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);

    GUID proc_id;
    memset(&proc_id, 0, sizeof(proc_id));
    CHECK(pCoGetProcessIdentifier(&proc_id) == G_S_OK);

    HWND hwnd = pCreateWindowExW(
        0, L"ObjRef124TestClass", L"ObjRef124", 0, 0, 0, 32, 32, NULL, NULL, NULL, NULL);
    CHECK(hwnd != NULL);

    /* 2. Full retail ole32 WIP round-trip with unaligned (+1) buffers + TABLESTRONG + NOPING. */
    GuestObj target;
    memset(&target, 0, sizeof(target));
    target.lpVtbl = &g_obj_vtbl;
    target.refs = 1;

    BYTE raw_ref[sizeof(G_OBJREF) + 2];
    BYTE raw_oxid[sizeof(G_OXID_INFO) + 2];
    BYTE raw_iid[sizeof(GUID) + 2];
    memset(raw_ref, 0xAA, sizeof(raw_ref));
    memset(raw_oxid, 0xBB, sizeof(raw_oxid));
    memset(raw_iid, 0xCC, sizeof(raw_iid));
    memcpy(raw_iid + 1, &G_IID_CUSTOM, sizeof(GUID));

    CHECK(pInternalMarshalObjRef(
        raw_ref + 1,
        (const GUID *)(const void *)(raw_iid + 1),
        &target,
        G_MSHLFLAGS_TABLESTRONG | G_MSHLFLAGS_NOPING,
        G_MSHCTX_LOCAL,
        NULL) == G_S_OK);
    CHECK(raw_ref[0] == 0xAA && raw_ref[sizeof(raw_ref) - 1] == 0xAA);
    CHECK(target.refs == 2);

    G_OBJREF wire;
    memcpy(&wire, raw_ref + 1, sizeof(wire));
    CHECK(wire.signature == G_OBJREF_SIGNATURE);
    CHECK(wire.flags == G_OBJREF_STANDARD);
    CHECK(memcmp(&wire.iid, &G_IID_CUSTOM, sizeof(GUID)) == 0);
    CHECK(wire.std.flags == G_SORF_NOPING);
    CHECK(wire.std.cPublicRefs == 0u);
    CHECK(wire.std.oxid != 0ULL && wire.std.oid != 0ULL);
    CHECK(memcmp(&wire.std.ipid, &G_GUID_ZERO, sizeof(GUID)) != 0);
    CHECK(wire.oxid_entry != 0ULL);

    CHECK(pInternalFillLocalOXIDInfo(raw_ref + 1, raw_oxid + 1) == G_S_OK);
    CHECK(raw_oxid[0] == 0xBB && raw_oxid[sizeof(raw_oxid) - 1] == 0xBB);

    G_OXID_INFO oxid_info;
    memcpy(&oxid_info, raw_oxid + 1, sizeof(oxid_info));
    CHECK(oxid_info.dwTid == GetCurrentThreadId());
    CHECK(oxid_info.dwPid == GetCurrentProcessId());
    CHECK(oxid_info.dwAuthnHint == 1u);
    CHECK(oxid_info.wMajorVersion == 5u && oxid_info.wMinorVersion == 7u);
    CHECK(memcmp(&oxid_info.ipidRemUnknown, &G_GUID_ZERO, sizeof(GUID)) != 0);
    CHECK(oxid_info.dwFlags == G_OXIDF_STASERVER);
    CHECK(memcmp(&oxid_info.guidProcessIdentifier, &proc_id, sizeof(GUID)) == 0);
    CHECK(oxid_info.psa != NULL);
    CHECK(oxid_info.psa->wNumEntries >= 4u && oxid_info.psa->wSecurityOffset < oxid_info.psa->wNumEntries);

    uint64_t wip_cookie = 0ULL;
    CHECK(pInternalRegisterWindowPropInterface(
        hwnd, raw_ref + 1 + offsetof(G_OBJREF, std), raw_oxid + 1, TRUE, &wip_cookie) == G_S_OK);
    CHECK(wip_cookie != 0ULL);

    /* Ownership: retail ole32 frees InternalFillLocalOXIDInfo's psa via HeapFree(GetProcessHeap()). */
    CHECK(HeapFree(GetProcessHeap(), 0u, oxid_info.psa) == TRUE);

    /* Free marshal-side OBJREF OXID ref; idempotent second free; cleared slot rejects reuse. */
    pInternalFreeObjRef(raw_ref + 1);
    memcpy(&wire, raw_ref + 1, sizeof(wire));
    CHECK(wire.oxid_entry == 0ULL);
    pInternalFreeObjRef(raw_ref + 1);
    CHECK(pInternalFillLocalOXIDInfo(raw_ref + 1, raw_oxid + 1) == G_RPC_E_INVALID_OBJREF);
    CHECK(target.refs == 2);

    /* Two unmarshals via WIP peek -> CompleteObjRef -> UnmarshalObjRef -> FreeObjRef (unaligned). */
    for (int i = 0; i < 2; ++i) {
        BYTE dst_ref[sizeof(G_OBJREF) + 2];
        BYTE dst_oxid[sizeof(G_OXID_INFO) + 2];
        BYTE dst_local[sizeof(BOOL) + 2];
        BYTE dst_ppv[sizeof(void *) + 2];
        memset(dst_ref, 0, sizeof(dst_ref));
        memset(dst_oxid, 0, sizeof(dst_oxid));
        memset(dst_local, 0xDD, sizeof(dst_local));
        memset(dst_ppv, 0xEE, sizeof(dst_ppv));

        CHECK(pInternalGetWindowPropInterface(
            hwnd, wip_cookie, FALSE, dst_ref + 1 + offsetof(G_OBJREF, std), dst_oxid + 1) == G_S_OK);
        CHECK(pInternalCompleteObjRef(
            dst_ref + 1, dst_oxid + 1, (const GUID *)(const void *)(raw_iid + 1),
            (BOOL *)(void *)(dst_local + 1)) == G_S_OK);
        CHECK(dst_local[0] == 0xDD && dst_local[sizeof(dst_local) - 1] == 0xDD);
        BOOL f_local = FALSE;
        memcpy(&f_local, dst_local + 1, sizeof(f_local));
        CHECK(f_local == TRUE);

        G_OXID_INFO got_oxid;
        memcpy(&got_oxid, dst_oxid + 1, sizeof(got_oxid));
        CHECK(got_oxid.psa != NULL);
        pCoTaskMemFree(got_oxid.psa);

        CHECK(pInternalUnmarshalObjRef(dst_ref + 1, (void **)(void *)(dst_ppv + 1), FALSE) == G_S_OK);
        CHECK(dst_ppv[0] == 0xEE && dst_ppv[sizeof(dst_ppv) - 1] == 0xEE);
        void *iface = NULL;
        memcpy(&iface, dst_ppv + 1, sizeof(iface));
        CHECK(iface == (void *)&target);
        CHECK(target.refs == 3);
        call_release(iface);
        CHECK(target.refs == 2);
        pInternalFreeObjRef(dst_ref + 1);
    }

    /* Revoke WIP -> CompleteObjRef -> ReleaseMarshalObjRef -> FreeObjRef. */
    G_OBJREF rev_ref;
    G_OXID_INFO rev_oxid;
    memset(&rev_ref, 0, sizeof(rev_ref));
    memset(&rev_oxid, 0, sizeof(rev_oxid));
    BOOL rev_local = FALSE;
    CHECK(pInternalGetWindowPropInterface(
        hwnd, wip_cookie, TRUE, &rev_ref.std, &rev_oxid) == G_S_OK);
    CHECK(pInternalCompleteObjRef(&rev_ref, &rev_oxid, &G_IID_CUSTOM, &rev_local) == G_S_OK);
    CHECK(rev_local == TRUE);
    CHECK(rev_oxid.psa != NULL);
    pCoTaskMemFree(rev_oxid.psa);

    CHECK(pInternalReleaseMarshalObjRef(&rev_ref) == G_S_OK);
    CHECK(target.refs == 1);
    /* Second release on already-released local IPID is idempotent S_OK, no double-release. */
    CHECK(pInternalReleaseMarshalObjRef(&rev_ref) == G_S_OK);
    CHECK(target.refs == 1);
    void *after_rev = (void *)(uintptr_t)0x5555;
    CHECK(pInternalUnmarshalObjRef(&rev_ref, &after_rev, FALSE) == G_CO_E_OBJNOTCONNECTED);
    CHECK(after_rev == NULL);
    pInternalFreeObjRef(&rev_ref);

    /* 3. Genuine native COM object (CreateStreamOnHGlobal) with MSHLFLAGS_NORMAL. */
    void *stm = NULL;
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &stm) == G_S_OK && stm != NULL);
    G_OBJREF stm_ref;
    memset(&stm_ref, 0, sizeof(stm_ref));
    CHECK(pInternalMarshalObjRef(
        &stm_ref, &G_IID_IUNKNOWN, stm, G_MSHLFLAGS_NORMAL, G_MSHCTX_INPROC, NULL) == G_S_OK);
    CHECK(stm_ref.std.cPublicRefs == G_NORMAL_EXT_REFS);
    void *stm_out = NULL;
    CHECK(pInternalUnmarshalObjRef(&stm_ref, &stm_out, TRUE) == G_S_OK && stm_out != NULL);
    call_release(stm_out);
    void *stm_out2 = (void *)(uintptr_t)0x3333;
    CHECK(pInternalUnmarshalObjRef(&stm_ref, &stm_out2, FALSE) == G_CO_E_OBJNOTCONNECTED);
    CHECK(stm_out2 == NULL);
    pInternalFreeObjRef(&stm_ref);
    call_release(stm);

    /* 4. Cross-apartment STA worker (pfLocal == FALSE, RPC_E_WRONG_THREAD vs IAgileObject) + MTA. */
    GuestObj apt_obj, ag_obj, nm_obj;
    memset(&apt_obj, 0, sizeof(apt_obj));
    memset(&ag_obj, 0, sizeof(ag_obj));
    memset(&nm_obj, 0, sizeof(nm_obj));
    apt_obj.lpVtbl = &g_obj_vtbl; apt_obj.refs = 1;
    ag_obj.lpVtbl = &g_obj_vtbl;  ag_obj.refs = 1; ag_obj.agile = TRUE;
    nm_obj.lpVtbl = &g_obj_vtbl;  nm_obj.refs = 1; nm_obj.no_marshal = TRUE;

    G_OBJREF nm_ref;
    memset(&nm_ref, 0, sizeof(nm_ref));
    CHECK(pInternalMarshalObjRef(
        &nm_ref, &G_IID_IUNKNOWN, &nm_obj, G_MSHLFLAGS_NORMAL, G_MSHCTX_LOCAL, NULL)
        == G_CO_E_NOT_SUPPORTED);

    G_OBJREF apt_ref, ag_ref;
    G_OXID_INFO apt_oxid, ag_oxid;
    memset(&apt_ref, 0, sizeof(apt_ref));
    memset(&ag_ref, 0, sizeof(ag_ref));
    memset(&apt_oxid, 0, sizeof(apt_oxid));
    memset(&ag_oxid, 0, sizeof(ag_oxid));
    CHECK(pInternalMarshalObjRef(
        &apt_ref, &G_IID_CUSTOM, &apt_obj, G_MSHLFLAGS_TABLESTRONG, G_MSHCTX_LOCAL, NULL) == G_S_OK);
    CHECK(pInternalFillLocalOXIDInfo(&apt_ref, &apt_oxid) == G_S_OK);
    CHECK(pInternalMarshalObjRef(
        &ag_ref, &G_IID_CUSTOM, &ag_obj, G_MSHLFLAGS_TABLESTRONG, G_MSHCTX_LOCAL, NULL) == G_S_OK);
    CHECK(pInternalFillLocalOXIDInfo(&ag_ref, &ag_oxid) == G_S_OK);

    WorkerArgs wa;
    memset(&wa, 0, sizeof(wa));
    wa.pCoInitializeEx = pCoInitializeEx;
    wa.pCoUninitialize = pCoUninitialize;
    wa.pComplete = pInternalCompleteObjRef;
    wa.pUnmarshal = pInternalUnmarshalObjRef;
    wa.pRelease = pInternalReleaseMarshalObjRef;
    wa.pFree = pInternalFreeObjRef;
    wa.apt_std = apt_ref.std;
    wa.apt_oxid = apt_oxid;
    wa.apt_oxid.psa = NULL;
    wa.ag_std = ag_ref.std;
    wa.ag_oxid = ag_oxid;
    wa.ag_oxid.psa = NULL;

    HANDLE th = CreateThread(NULL, 0, cross_sta_worker, &wa, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 10000) == WAIT_OBJECT_0);
    DWORD exit_code = 99u;
    CHECK(GetExitCodeThread(th, &exit_code) == TRUE && exit_code == 0u);
    CloseHandle(th);
    CHECK(wa.apt_local == FALSE);
    CHECK(wa.apt_unmarshal_hr == G_RPC_E_WRONG_THREAD);
    CHECK(wa.apt_release_hr == G_RPC_E_WRONG_THREAD);
    CHECK(wa.ag_local == FALSE);
    CHECK(wa.ag_unmarshal_hr == G_S_OK && wa.ag_out == (void *)&ag_obj);

    CHECK(HeapFree(GetProcessHeap(), 0u, apt_oxid.psa) == TRUE);
    CHECK(HeapFree(GetProcessHeap(), 0u, ag_oxid.psa) == TRUE);

    /* MTA worker: dwTid == 0 and OXIDF_MTASERVER. */
    MtaArgs ma;
    memset(&ma, 0, sizeof(ma));
    ma.pCoInitializeEx = pCoInitializeEx;
    ma.pCoUninitialize = pCoUninitialize;
    ma.pMarshal = pInternalMarshalObjRef;
    ma.pFill = pInternalFillLocalOXIDInfo;
    ma.pRelease = pInternalReleaseMarshalObjRef;
    ma.pFree = pInternalFreeObjRef;
    ma.dw_tid = 0xdeadbeefu;
    HANDLE mth = CreateThread(NULL, 0, mta_worker, &ma, 0, NULL);
    CHECK(mth != NULL);
    CHECK(WaitForSingleObject(mth, 10000) == WAIT_OBJECT_0);
    CHECK(GetExitCodeThread(mth, &exit_code) == TRUE && exit_code == 0u);
    CloseHandle(mth);
    CHECK(ma.hr == G_S_OK && ma.dw_tid == 0u && ma.dw_flags == G_OXIDF_MTASERVER);

    /* CoDisconnectObject revokes live InternalMarshalObjRef entries. */
    CHECK(apt_obj.refs == 2);
    CHECK(pCoDisconnectObject(&apt_obj, 0u) == G_S_OK);
    CHECK(apt_obj.refs == 1);
    void *dc_out = NULL;
    CHECK(pInternalUnmarshalObjRef(&apt_ref, &dc_out, FALSE) == G_CO_E_OBJNOTCONNECTED);
    CHECK(pInternalReleaseMarshalObjRef(&apt_ref) == G_S_OK);
    pInternalFreeObjRef(&apt_ref);

    CHECK(pInternalReleaseMarshalObjRef(&ag_ref) == G_S_OK);
    CHECK(ag_obj.refs == 1);
    pInternalFreeObjRef(&ag_ref);

    /* 5. Reentrancy & output revalidation (no callbacks under locks). */
    GuestObj re_obj, other_obj;
    memset(&re_obj, 0, sizeof(re_obj));
    memset(&other_obj, 0, sizeof(other_obj));
    re_obj.lpVtbl = &g_obj_vtbl;    re_obj.refs = 1;
    other_obj.lpVtbl = &g_obj_vtbl; other_obj.refs = 1;

    G_OBJREF re_ref;
    memset(&re_ref, 0, sizeof(re_ref));
    CHECK(pInternalMarshalObjRef(
        &re_ref, &G_IID_IUNKNOWN, &re_obj, G_MSHLFLAGS_TABLESTRONG, G_MSHCTX_LOCAL, NULL) == G_S_OK);
    re_ref.iid = G_IID_CUSTOM;
    re_obj.reenter_release_objref = &re_ref;
    re_obj.reenter_release_hr = -1;
    void *re_out = NULL;
    CHECK(pInternalUnmarshalObjRef(&re_ref, &re_out, FALSE) == G_S_OK);
    CHECK(re_out == (void *)&re_obj);
    CHECK(re_obj.reenter_release_hr == G_S_OK);
    call_release(re_out);
    CHECK(re_obj.refs == 1);
    pInternalFreeObjRef(&re_ref);

    /* Reentrant Release during InternalReleaseMarshalObjRef. */
    G_OBJREF re_ref2;
    memset(&re_ref2, 0, sizeof(re_ref2));
    CHECK(pInternalMarshalObjRef(
        &re_ref2, &G_IID_IUNKNOWN, &re_obj, G_MSHLFLAGS_TABLESTRONG, G_MSHCTX_LOCAL, NULL) == G_S_OK);
    re_obj.reenter_marshal_on_release = &other_obj;
    re_obj.reenter_marshal_hr = -1;
    CHECK(pInternalReleaseMarshalObjRef(&re_ref2) == G_S_OK);
    CHECK(re_obj.reenter_marshal_hr == G_S_OK);
    CHECK(re_obj.refs == 1 && other_obj.refs == 1);
    pInternalFreeObjRef(&re_ref2);

    /* Pin/revalidate guest output pages when QI callback changes protection to PAGE_NOACCESS. */
    BYTE *dyn_page = (BYTE *)VirtualAlloc(
        NULL, G_GUARD_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(dyn_page != NULL);

    re_obj.protect_page_on_qi = dyn_page;
    re_obj.protect_done = FALSE;
    CHECK(pInternalMarshalObjRef(
        dyn_page, &G_IID_CUSTOM, &re_obj, G_MSHLFLAGS_TABLESTRONG, G_MSHCTX_LOCAL, NULL)
        == G_E_POINTER);
    CHECK(re_obj.protect_done == TRUE && re_obj.refs == 1);

    CHECK(VirtualProtect(dyn_page, G_GUARD_STRIDE, PAGE_READWRITE, &old_prot) == TRUE);
    G_OBJREF re_ref3;
    memset(&re_ref3, 0, sizeof(re_ref3));
    CHECK(pInternalMarshalObjRef(
        &re_ref3, &G_IID_IUNKNOWN, &re_obj, G_MSHLFLAGS_TABLESTRONG, G_MSHCTX_LOCAL, NULL) == G_S_OK);
    re_ref3.iid = G_IID_CUSTOM;
    re_obj.protect_page_on_qi = dyn_page;
    re_obj.protect_done = FALSE;
    CHECK(pInternalUnmarshalObjRef(&re_ref3, (void **)(void *)dyn_page, FALSE) == G_E_POINTER);
    CHECK(re_obj.protect_done == TRUE && re_obj.refs == 2);
    CHECK(pInternalReleaseMarshalObjRef(&re_ref3) == G_S_OK);
    CHECK(re_obj.refs == 1);
    pInternalFreeObjRef(&re_ref3);
    CHECK(VirtualFree(dyn_page, 0u, MEM_RELEASE) == TRUE);

    /* 6. External (foreign PID) OXID via InternalCompleteObjRef. */
    G_OXID_INFO foreign_oxid;
    memset(&foreign_oxid, 0, sizeof(foreign_oxid));
    foreign_oxid.dwTid = 77u;
    foreign_oxid.dwPid = GetCurrentProcessId() + 1234u;
    foreign_oxid.dwAuthnHint = 1u;
    foreign_oxid.wMajorVersion = 5u;
    foreign_oxid.wMinorVersion = 7u;
    foreign_oxid.ipidRemUnknown = G_IID_CUSTOM;
    foreign_oxid.guidProcessIdentifier = G_IID_UNSUPPORTED;

    G_OBJREF ext_ref;
    memset(&ext_ref, 0, sizeof(ext_ref));
    ext_ref.std.cPublicRefs = 5u;
    ext_ref.std.oxid = 0xfeedface12345678ULL;
    ext_ref.std.oid = 0x10203040ULL;
    ext_ref.std.ipid = G_IID_UNSUPPORTED;
    BOOL ext_local = TRUE;
    CHECK(pInternalCompleteObjRef(&ext_ref, &foreign_oxid, &G_IID_IUNKNOWN, &ext_local) == G_S_OK);
    CHECK(ext_local == FALSE);
    G_OXID_INFO dummy_oxid;
    memset(&dummy_oxid, 0, sizeof(dummy_oxid));
    CHECK(pInternalFillLocalOXIDInfo(&ext_ref, &dummy_oxid) == G_RPC_E_INVALID_OBJREF);
    void *ext_out = (void *)(uintptr_t)0x4444;
    CHECK(pInternalUnmarshalObjRef(&ext_ref, &ext_out, FALSE) == G_CO_E_OBJNOTCONNECTED);
    CHECK(ext_out == NULL);
    CHECK(pInternalReleaseMarshalObjRef(&ext_ref) == G_CO_E_NOT_SUPPORTED);
    pInternalFreeObjRef(&ext_ref);

    /* 7. Negative & guard-page (0x4000 stride) boundary tests for all 6 exports. */
    G_OBJREF ok_ref;
    G_OXID_INFO ok_oxid;
    memset(&ok_ref, 0, sizeof(ok_ref));
    memset(&ok_oxid, 0, sizeof(ok_oxid));
    BOOL ok_local = FALSE;
    void *ok_ppv = NULL;

    CHECK(pInternalMarshalObjRef(NULL, &G_IID_IUNKNOWN, &re_obj, 0u, 0u, NULL) == G_E_POINTER);
    CHECK(pInternalMarshalObjRef(&ok_ref, NULL, &re_obj, 0u, 0u, NULL) == G_E_POINTER);
    CHECK(pInternalMarshalObjRef(&ok_ref, &G_IID_IUNKNOWN, NULL, 0u, 0u, NULL) == G_E_INVALIDARG);
    CHECK(pInternalMarshalObjRef(
        &ok_ref, &G_IID_IUNKNOWN, &re_obj, 0u, 0u, (void *)(uintptr_t)1) == G_E_INVALIDARG);
    CHECK(pInternalMarshalObjRef(&ok_ref, &G_IID_IUNKNOWN, &re_obj, 0x80u, 0u, NULL) == G_E_INVALIDARG);
    CHECK(pInternalMarshalObjRef(
        &ok_ref, &G_IID_IUNKNOWN, &re_obj, 0u, G_MSHCTX_DIFFERENTMACHINE, NULL)
        == G_CO_E_NOT_SUPPORTED);
    CHECK(pInternalMarshalObjRef(
        &ok_ref, &G_IID_IUNKNOWN, &re_obj, G_MSHLFLAGS_TABLEWEAK, G_MSHCTX_LOCAL, NULL)
        == G_CO_E_NOT_SUPPORTED);
    CHECK(pInternalMarshalObjRef(
        &ok_ref, &G_IID_UNSUPPORTED, &re_obj, 0u, G_MSHCTX_LOCAL, NULL) == G_E_NOINTERFACE);

    CHECK(pInternalMarshalObjRef(
        boundary - (sizeof(G_OBJREF) - 1u), &G_IID_IUNKNOWN, &re_obj, 0u, 0u, NULL) == G_E_POINTER);
    CHECK(pInternalMarshalObjRef(
        &ok_ref, (const GUID *)(const void *)(boundary - 8u), &re_obj, 0u, 0u, NULL) == G_E_POINTER);
    CHECK(pInternalFillLocalOXIDInfo(boundary - (sizeof(G_OBJREF) - 1u), &ok_oxid) == G_E_POINTER);
    CHECK(pInternalFillLocalOXIDInfo(&ok_ref, boundary - (sizeof(G_OXID_INFO) - 1u)) == G_E_POINTER);
    CHECK(pInternalCompleteObjRef(
        boundary - (sizeof(G_OBJREF) - 1u), &ok_oxid, &G_IID_IUNKNOWN, &ok_local) == G_E_POINTER);
    CHECK(pInternalCompleteObjRef(
        &ok_ref, boundary - (sizeof(G_OXID_INFO) - 1u), &G_IID_IUNKNOWN, &ok_local) == G_E_POINTER);
    CHECK(pInternalCompleteObjRef(
        &ok_ref, &ok_oxid, (const GUID *)(const void *)(boundary - 8u), &ok_local) == G_E_POINTER);
    CHECK(pInternalCompleteObjRef(
        &ok_ref, &ok_oxid, &G_IID_IUNKNOWN, (BOOL *)(void *)(boundary - 2u)) == G_E_POINTER);

    G_OXID_INFO bad_psa_oxid;
    memset(&bad_psa_oxid, 0, sizeof(bad_psa_oxid));
    bad_psa_oxid.dwPid = GetCurrentProcessId();
    bad_psa_oxid.psa = (G_DUALSTRINGARRAY *)(void *)(boundary - 2u);
    CHECK(pInternalCompleteObjRef(&ok_ref, &bad_psa_oxid, &G_IID_IUNKNOWN, &ok_local) == G_E_POINTER);

    uint16_t bad_psa_vals[4] = { 2u, 5u, 0u, 0u }; /* wSecurityOffset > wNumEntries */
    bad_psa_oxid.psa = (G_DUALSTRINGARRAY *)(void *)bad_psa_vals;
    CHECK(pInternalCompleteObjRef(&ok_ref, &bad_psa_oxid, &G_IID_IUNKNOWN, &ok_local) == G_E_INVALIDARG);

    CHECK(pInternalUnmarshalObjRef(boundary - (sizeof(G_OBJREF) - 1u), &ok_ppv, FALSE) == G_E_POINTER);
    CHECK(pInternalUnmarshalObjRef(&ok_ref, (void **)(void *)(boundary - 4u), FALSE) == G_E_POINTER);
    CHECK(pInternalReleaseMarshalObjRef(boundary - (sizeof(G_OBJREF) - 1u)) == G_E_POINTER);

    ok_ref.signature = G_OBJREF_SIGNATURE;
    ok_ref.flags = G_OBJREF_CUSTOM;
    CHECK(pInternalReleaseMarshalObjRef(&ok_ref) == G_RPC_E_INVALID_OBJREF);
    CHECK(pInternalUnmarshalObjRef(&ok_ref, &ok_ppv, FALSE) == G_RPC_E_INVALID_OBJREF);

    pInternalFreeObjRef(boundary - (sizeof(G_OBJREF) - 1u));
    pInternalFreeObjRef(boundary);
    pInternalFreeObjRef(&ok_ref);

    CHECK(pDestroyWindow(hwnd) == TRUE);
    pCoUninitialize();

    CHECK(VirtualFree(guard_pages, 0u, MEM_RELEASE) == TRUE);
    CHECK(FreeLibrary(user32) == TRUE);
    CHECK(FreeLibrary(ole32) == TRUE);
    CHECK(FreeLibrary(combase) == TRUE);
    puts("PASS zero_objref124");
    return 0;
}
