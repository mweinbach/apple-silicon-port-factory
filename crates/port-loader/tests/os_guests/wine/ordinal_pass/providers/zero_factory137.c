// Dynamic Win64 guest test for retail-verified shcore.dll COM class factory
// and ordinal-only routes backed by crates/win32-rt/src/misc/shcore/factory137.rs:
//   - DllGetClassObject (CLSID_OplockProvider -> SimpleClassFactory<COplockProvider>)
//   - #189 SHCreateOplockProvider (COplockProvider: IOplockProvider + FTM IMarshal/IAgileObject,
//     genuine in-process lease conflict rejection and breaking on conflicting guest opens)
//   - #227 RegisterScaleChangeSink (device-scoped IScaleChangeSink + RevokeScaleChangeNotifications,
//     executable slot validation, reentrant cross-revoke, generation-aware dispatch)
//
// Withheld Wine stub ordinals (#117 CreateRandomAccessStreamOnPlaceholderFile,
// #225 CanOverrideScaleFactor, #226 GetScalingOverride) are verified to remain
// distinct unresolved stub thunks without invoking them.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define GUARD_STRIDE             0x4000u
#define HR_OK                    ((HRESULT)0x00000000L)
#define HR_FALSE                 ((HRESULT)0x00000001L)
#define HR_NOINTERFACE           ((HRESULT)0x80004002L)
#define HR_POINTER               ((HRESULT)0x80004003L)
#define HR_CLASS_NOAGG           ((HRESULT)0x80040110L)
#define HR_CLASS_NOTAVAIL        ((HRESULT)0x80040111L)
#define HR_FILE_NOT_FOUND        ((HRESULT)0x80070002L)
#define HR_INVALID_HANDLE        ((HRESULT)0x80070006L)
#define HR_SHARING_VIOLATION     ((HRESULT)0x80070020L)
#define HR_INVALIDARG            ((HRESULT)0x80070057L)
#define HR_OPLOCK_NOT_GRANTED    ((HRESULT)0x8007012CL)
#define HR_INVALID_STATE         ((HRESULT)0x8007139FL)

#define REQUEST_OPLOCK_OPEN_REPARSE_POINT 1u

static const GUID k_CLSID_OplockProvider = {
    0xe2eb4ca4u, 0xc96eu, 0x4da4u,
    { 0x94u, 0xb1u, 0x67u, 0x3cu, 0x83u, 0x34u, 0xa5u, 0xbbu }
};
static const GUID k_CLSID_WithheldStreamProxy = {
    0x7e57f418u, 0x1f71u, 0x4411u,
    { 0x9eu, 0x09u, 0x45u, 0x88u, 0x4fu, 0x4fu, 0x47u, 0x14u }
};
static const GUID k_CLSID_Unknown = {
    0x13701370u, 0x1370u, 0x4137u,
    { 0x81u, 0x37u, 0x11u, 0x22u, 0x33u, 0x44u, 0x55u, 0x66u }
};
static const GUID k_IID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID k_IID_IClassFactory = {
    0x00000001u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID k_IID_IMarshal = {
    0x00000003u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID k_IID_IWeakReferenceSource = {
    0x00000038u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID k_IID_IAgileObject = {
    0x94ea2b94u, 0xe9ccu, 0x49e0u,
    { 0xc0u, 0xffu, 0xeeu, 0x64u, 0xcau, 0x8fu, 0x5bu, 0x90u }
};
static const GUID k_IID_IOplockProvider = {
    0x3119d9abu, 0xdc96u, 0x4508u,
    { 0xbcu, 0x7du, 0x14u, 0xfbu, 0xb3u, 0xcbu, 0x05u, 0xe2u }
};

typedef HRESULT (WINAPI *DllGetClassObjectFn)(const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *SHCreateOplockProviderFn)(const GUID *, void **);
typedef HRESULT (WINAPI *RegisterScaleChangeSinkFn)(int, void *, DWORD *);
typedef HRESULT (WINAPI *RevokeScaleChangeNotificationsFn)(int, DWORD);
typedef HRESULT (WINAPI *SetDesignModeScaleFactorFn)(int, UINT);
typedef int     (WINAPI *GetScaleFactorForDeviceFn)(int);

// Explicit Win64 COM vtables matching retail shcore.dll layouts.
typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
} UnkVtbl;

typedef struct {
    const UnkVtbl *vtbl;
} UnkObj;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *CreateInstance)(void *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(void *, BOOL);
} ClassFactoryVtbl;

typedef struct {
    const ClassFactoryVtbl *vtbl;
} ClassFactoryObj;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *CanProduceOplock)(void *, LPCWSTR);
    HRESULT (WINAPI *RequestOplock)(void *, LPCWSTR, DWORD, void *);
    HRESULT (WINAPI *RequestOplockOnHandle)(void *, HANDLE, void *);
    HRESULT (WINAPI *GetDuplicateOplockHandle)(void *, HANDLE *);
    HRESULT (WINAPI *RelinquishOplock)(void *);
    HRESULT (WINAPI *RequestOplockWithoutActivityInFolder)(void *, HANDLE, void *);
} OplockProviderVtbl;

typedef struct {
    const OplockProviderVtbl *vtbl;
} OplockProviderObj;

// --- Guest mock IWeakReference + IWeakReferenceSource (for IOplockCallback) ---

typedef struct {
    const UnkVtbl *vtbl;
    LONG refs;
    OplockProviderObj *reenter_prov;
    HRESULT reenter_relinquish_hr;
    HRESULT reenter_dup_hr;
    int reenter_dup_signaled;
} MockWeakRef;

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static HRESULT WINAPI weak_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_IID_IUnknown)) {
        MockWeakRef *w = (MockWeakRef *)self;
        InterlockedIncrement(&w->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI weak_addref(void *self) {
    MockWeakRef *w = (MockWeakRef *)self;
    return (ULONG)InterlockedIncrement(&w->refs);
}

static ULONG WINAPI weak_release(void *self) {
    MockWeakRef *w = (MockWeakRef *)self;
    OplockProviderObj *prov = w->reenter_prov;
    if (prov != NULL) {
        w->reenter_prov = NULL;
        HANDLE dup = NULL;
        w->reenter_dup_hr = prov->vtbl->GetDuplicateOplockHandle(prov, &dup);
        if (w->reenter_dup_hr == HR_OK && dup != NULL) {
            w->reenter_dup_signaled = (WaitForSingleObject(dup, 0) == WAIT_OBJECT_0) ? 1 : 0;
            CloseHandle(dup);
        }
        w->reenter_relinquish_hr = prov->vtbl->RelinquishOplock(prov);
    }
    return (ULONG)InterlockedDecrement(&w->refs);
}

static const UnkVtbl k_weak_vtbl = {
    weak_qi,
    weak_addref,
    weak_release,
};

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *GetWeakReference)(void *, void **);
} WeakSourceVtbl;

typedef struct {
    const WeakSourceVtbl *vtbl;
    LONG refs;
    int support_weak;
    MockWeakRef *weak;
    OplockProviderObj *reenter_prov;
    HRESULT reenter_relinquish_hr;
    HRESULT reenter_dup_hr;
} MockOplockCallback;

static HRESULT WINAPI cb_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    MockOplockCallback *cb = (MockOplockCallback *)self;
    if (guid_eq(riid, &k_IID_IUnknown) ||
        (cb->support_weak && guid_eq(riid, &k_IID_IWeakReferenceSource))) {
        InterlockedIncrement(&cb->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}

static ULONG WINAPI cb_addref(void *self) {
    MockOplockCallback *cb = (MockOplockCallback *)self;
    return (ULONG)InterlockedIncrement(&cb->refs);
}

static ULONG WINAPI cb_release(void *self) {
    MockOplockCallback *cb = (MockOplockCallback *)self;
    return (ULONG)InterlockedDecrement(&cb->refs);
}

static HRESULT WINAPI cb_get_weak(void *self, void **out) {
    MockOplockCallback *cb = (MockOplockCallback *)self;
    if (cb->reenter_prov != NULL) {
        OplockProviderObj *prov = cb->reenter_prov;
        cb->reenter_prov = NULL;
        cb->reenter_relinquish_hr = prov->vtbl->RelinquishOplock(prov);
        HANDLE dummy = (HANDLE)(uintptr_t)0x5678;
        cb->reenter_dup_hr = prov->vtbl->GetDuplicateOplockHandle(prov, &dummy);
    }
    if (!out || !cb->weak) return HR_POINTER;
    InterlockedIncrement(&cb->weak->refs);
    *out = cb->weak;
    return HR_OK;
}

static const WeakSourceVtbl k_cb_vtbl = {
    cb_qi,
    cb_addref,
    cb_release,
    cb_get_weak,
};

// --- Guest mock IScaleChangeSink ---

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *ScaleChanged)(void *, UINT);
} ScaleSinkVtbl;

typedef struct {
    const ScaleSinkVtbl *vtbl;
    LONG refs;
    UINT calls;
    UINT last_scale;
    RevokeScaleChangeNotificationsFn revoke_fn;
    int self_revoke_dev;
    DWORD self_revoke_cookie;
    HRESULT self_revoke_hr;
    SetDesignModeScaleFactorFn set_scale_fn;
    UINT reenter_scale;
} MockScaleSink;

static HRESULT WINAPI sink_qi(void *self, const GUID *riid, void **ppv) {
    (void)self;
    (void)riid;
    if (ppv) *ppv = NULL;
    return HR_NOINTERFACE;
}

static ULONG WINAPI sink_addref(void *self) {
    MockScaleSink *s = (MockScaleSink *)self;
    return (ULONG)InterlockedIncrement(&s->refs);
}

static ULONG WINAPI sink_release(void *self) {
    MockScaleSink *s = (MockScaleSink *)self;
    return (ULONG)InterlockedDecrement(&s->refs);
}

static HRESULT WINAPI sink_changed(void *self, UINT scale) {
    MockScaleSink *s = (MockScaleSink *)self;
    s->last_scale = scale;
    s->calls++;
    if (s->self_revoke_cookie != 0 && s->revoke_fn != NULL) {
        DWORD c = s->self_revoke_cookie;
        s->self_revoke_cookie = 0;
        s->self_revoke_hr = s->revoke_fn(s->self_revoke_dev, c);
    }
    if (s->reenter_scale != 0 && s->set_scale_fn != NULL) {
        UINT next = s->reenter_scale;
        s->reenter_scale = 0;
        (void)s->set_scale_fn(0, next);
    }
    return HR_OK;
}

static const ScaleSinkVtbl k_sink_vtbl = {
    sink_qi,
    sink_addref,
    sink_release,
    sink_changed,
};

static const ScaleSinkVtbl k_null_slot3_vtbl = {
    sink_qi,
    sink_addref,
    sink_release,
    NULL,
};

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE shcore = LoadLibraryW(L"shcore.dll");
    CHECK(k32 != NULL && shcore != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(shcore));

    DllGetClassObjectFn pDllGetClassObject =
        (DllGetClassObjectFn)(void *)GetProcAddress(shcore, "DllGetClassObject");
    SHCreateOplockProviderFn pSHCreateOplockProvider =
        (SHCreateOplockProviderFn)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(189));
    RegisterScaleChangeSinkFn pRegisterScaleChangeSink =
        (RegisterScaleChangeSinkFn)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(227));
    RevokeScaleChangeNotificationsFn pRevokeScaleChangeNotifications =
        (RevokeScaleChangeNotificationsFn)(void *)GetProcAddress(shcore, "RevokeScaleChangeNotifications");
    SetDesignModeScaleFactorFn pSetDesignModeScaleFactor =
        (SetDesignModeScaleFactorFn)(void *)GetProcAddress(shcore, MAKEINTRESOURCEA(228));
    GetScaleFactorForDeviceFn pGetScaleFactorForDevice =
        (GetScaleFactorForDeviceFn)(void *)GetProcAddress(shcore, "GetScaleFactorForDevice");

    CHECK(pDllGetClassObject != NULL);
    CHECK(pSHCreateOplockProvider != NULL);
    CHECK(pRegisterScaleChangeSink != NULL);
    CHECK(pRevokeScaleChangeNotifications != NULL);
    CHECK(pSetDesignModeScaleFactor != NULL);
    CHECK(pGetScaleFactorForDevice != NULL);

    // ------------------------------------------------------------------
    // 0. Direct candidate probes first
    // ------------------------------------------------------------------
    {
        ClassFactoryObj *probe_cf = NULL;
        CHECK(pDllGetClassObject(&k_CLSID_OplockProvider, &k_IID_IClassFactory, (void **)&probe_cf) == HR_OK);
        CHECK(probe_cf != NULL);
        CHECK(probe_cf->vtbl->Release(probe_cf) == 0);

        OplockProviderObj *probe_op = NULL;
        CHECK(pSHCreateOplockProvider(&k_IID_IOplockProvider, (void **)&probe_op) == HR_OK);
        CHECK(probe_op != NULL);
        CHECK(probe_op->vtbl->CanProduceOplock(probe_op, L"C:\\probe.bin") == HR_OK);
        CHECK(probe_op->vtbl->Release(probe_op) == 0);

        MockScaleSink probe_sink = { &k_sink_vtbl, 1, 0, 0, NULL, 0, 0, HR_OK, NULL, 0 };
        DWORD probe_cookie = 0;
        CHECK(pRegisterScaleChangeSink(0, &probe_sink, &probe_cookie) == HR_OK);
        CHECK(probe_cookie != 0 && probe_sink.refs == 2);
        CHECK(pRevokeScaleChangeNotifications(0, probe_cookie) == HR_OK);
        CHECK(probe_sink.refs == 1);
    }

    // Withheld Wine exception-backed ordinals (#117, #225, #226) remain
    // distinct unresolved stub thunks and are never invoked.
    FARPROC pOrd117 = GetProcAddress(shcore, MAKEINTRESOURCEA(117));
    FARPROC pOrd225 = GetProcAddress(shcore, MAKEINTRESOURCEA(225));
    FARPROC pOrd226 = GetProcAddress(shcore, MAKEINTRESOURCEA(226));
    CHECK(pOrd117 != NULL && pOrd225 != NULL && pOrd226 != NULL);
    CHECK((void *)pOrd117 != (void *)pDllGetClassObject &&
          (void *)pOrd117 != (void *)pSHCreateOplockProvider &&
          (void *)pOrd117 != (void *)pRegisterScaleChangeSink);
    CHECK((void *)pOrd225 != (void *)pDllGetClassObject &&
          (void *)pOrd225 != (void *)pSHCreateOplockProvider &&
          (void *)pOrd225 != (void *)pRegisterScaleChangeSink);
    CHECK((void *)pOrd226 != (void *)pDllGetClassObject &&
          (void *)pOrd226 != (void *)pSHCreateOplockProvider &&
          (void *)pOrd226 != (void *)pRegisterScaleChangeSink);

    // Prepare 0x4000-stride guard pages (committed page + PAGE_NOACCESS + PAGE_READONLY).
    BYTE *guard_region = (BYTE *)VirtualAlloc(
        NULL, GUARD_STRIDE * 3u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_region != NULL);
    BYTE *noaccess_page = guard_region + GUARD_STRIDE;
    BYTE *ro_page = guard_region + GUARD_STRIDE * 2u;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(noaccess_page, GUARD_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro_page, GUARD_STRIDE, PAGE_READONLY, &old_prot));

    // ------------------------------------------------------------------
    // 1. DllGetClassObject & SimpleClassFactory<COplockProvider>
    // ------------------------------------------------------------------
    {
        unsigned char out_raw[10];
        memset(out_raw, 0x5A, sizeof(out_raw));
        void **unaligned_ppv = (void **)(out_raw + 1);
        void *sentinel = (void *)(uintptr_t)0xDEADBEEFULL;
        memcpy(out_raw + 1, &sentinel, sizeof(void *));

        // Null / guard / read-only parameter checks.
        CHECK(pDllGetClassObject(&k_CLSID_OplockProvider, &k_IID_IClassFactory, NULL) == HR_POINTER);
        CHECK(pDllGetClassObject(&k_CLSID_OplockProvider, &k_IID_IClassFactory, (void **)noaccess_page) == HR_POINTER);
        CHECK(pDllGetClassObject(&k_CLSID_OplockProvider, &k_IID_IClassFactory, (void **)ro_page) == HR_POINTER);
        CHECK(pDllGetClassObject(NULL, &k_IID_IClassFactory, unaligned_ppv) == HR_POINTER);
        void *got = sentinel;
        memcpy(&got, out_raw + 1, sizeof(void *));
        CHECK(got == NULL && out_raw[0] == 0x5A && out_raw[9] == 0x5A);

        CHECK(pDllGetClassObject(&k_CLSID_OplockProvider, NULL, unaligned_ppv) == HR_POINTER);
        // Straddling committed -> PAGE_NOACCESS boundary (only 8 bytes readable).
        const GUID *straddle_guid = (const GUID *)(noaccess_page - 8);
        CHECK(pDllGetClassObject(straddle_guid, &k_IID_IClassFactory, unaligned_ppv) == HR_POINTER);
        CHECK(pDllGetClassObject(&k_CLSID_OplockProvider, straddle_guid, unaligned_ppv) == HR_POINTER);

        // Unknown CLSID and withheld cross-process proxy CLSID -> CLASS_E_CLASSNOTAVAILABLE.
        CHECK(pDllGetClassObject(&k_CLSID_Unknown, &k_IID_IClassFactory, unaligned_ppv) == HR_CLASS_NOTAVAIL);
        CHECK(pDllGetClassObject(&k_CLSID_WithheldStreamProxy, &k_IID_IClassFactory, unaligned_ppv) == HR_CLASS_NOTAVAIL);
        // Unsupported interface on CLSID_OplockProvider -> E_NOINTERFACE.
        CHECK(pDllGetClassObject(&k_CLSID_OplockProvider, &k_IID_IOplockProvider, unaligned_ppv) == HR_NOINTERFACE);

        // Unaligned CLSID + IID + ppv success path.
        unsigned char clsid_raw[18];
        unsigned char iid_raw[18];
        memcpy(clsid_raw + 1, &k_CLSID_OplockProvider, sizeof(GUID));
        memcpy(iid_raw + 1, &k_IID_IUnknown, sizeof(GUID));
        CHECK(pDllGetClassObject((const GUID *)(clsid_raw + 1), (const GUID *)(iid_raw + 1), unaligned_ppv) == HR_OK);
        UnkObj *cf_unk = NULL;
        memcpy(&cf_unk, out_raw + 1, sizeof(void *));
        CHECK(cf_unk != NULL && out_raw[0] == 0x5A && out_raw[9] == 0x5A);

        ClassFactoryObj *cf = NULL;
        CHECK(cf_unk->vtbl->QueryInterface(cf_unk, &k_IID_IClassFactory, (void **)&cf) == HR_OK);
        CHECK((void *)cf == (void *)cf_unk);
        CHECK(cf->vtbl->QueryInterface(cf, &k_IID_IOplockProvider, (void **)&got) == HR_NOINTERFACE);
        CHECK(cf->vtbl->QueryInterface(cf, &k_IID_IClassFactory, (void **)ro_page) == HR_POINTER);
        CHECK(cf->vtbl->LockServer(cf, TRUE) == HR_OK);
        CHECK(cf->vtbl->LockServer(cf, FALSE) == HR_OK);

        // Non-aggregatable CreateInstance checks.
        OplockProviderObj *inst = NULL;
        CHECK(cf->vtbl->CreateInstance(cf, cf, &k_IID_IOplockProvider, (void **)&inst) == HR_CLASS_NOAGG);
        CHECK(inst == NULL);
        CHECK(cf->vtbl->CreateInstance(cf, NULL, &k_IID_IClassFactory, (void **)&inst) == HR_NOINTERFACE);
        CHECK(cf->vtbl->CreateInstance(cf, NULL, &k_IID_IOplockProvider, (void **)noaccess_page) == HR_POINTER);
        CHECK(cf->vtbl->CreateInstance(cf, NULL, &k_IID_IOplockProvider, (void **)&inst) == HR_OK);
        CHECK(inst != NULL);

        // COM live identity checks across IUnknown, IOplockProvider, IAgileObject, IMarshal.
        UnkObj *u1 = NULL, *agile = NULL, *marshal = NULL, *u_from_agile = NULL, *u_from_marshal = NULL;
        OplockProviderObj *op_from_marshal = NULL;
        CHECK(inst->vtbl->QueryInterface(inst, &k_IID_IUnknown, (void **)&u1) == HR_OK);
        CHECK(inst->vtbl->QueryInterface(inst, &k_IID_IAgileObject, (void **)&agile) == HR_OK);
        CHECK(inst->vtbl->QueryInterface(inst, &k_IID_IMarshal, (void **)&marshal) == HR_OK);
        CHECK(u1 != NULL && agile != NULL && marshal != NULL);
        CHECK((void *)u1 == (void *)inst);
        CHECK(agile->vtbl->QueryInterface(agile, &k_IID_IUnknown, (void **)&u_from_agile) == HR_OK);
        CHECK(marshal->vtbl->QueryInterface(marshal, &k_IID_IUnknown, (void **)&u_from_marshal) == HR_OK);
        CHECK(marshal->vtbl->QueryInterface(marshal, &k_IID_IOplockProvider, (void **)&op_from_marshal) == HR_OK);
        CHECK((void *)u_from_agile == (void *)u1);
        CHECK((void *)u_from_marshal == (void *)u1);
        CHECK((void *)op_from_marshal == (void *)inst);
        CHECK(marshal->vtbl->QueryInterface(marshal, &k_IID_IClassFactory, (void **)&got) == HR_NOINTERFACE);

        op_from_marshal->vtbl->Release(op_from_marshal);
        u_from_marshal->vtbl->Release(u_from_marshal);
        u_from_agile->vtbl->Release(u_from_agile);
        marshal->vtbl->Release(marshal);
        agile->vtbl->Release(agile);
        u1->vtbl->Release(u1);
        CHECK(inst->vtbl->Release(inst) == 0);
        cf->vtbl->Release(cf);
        CHECK(cf_unk->vtbl->Release(cf_unk) == 0);
    }

    // ------------------------------------------------------------------
    // 2. #189 SHCreateOplockProvider & IOplockProvider lifecycle
    // ------------------------------------------------------------------
    WCHAR temp_dir[MAX_PATH];
    DWORD dir_len = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(dir_len > 0 && dir_len < MAX_PATH - 48);
    WCHAR file_path[MAX_PATH];
    WCHAR sibling_path[MAX_PATH];
    WCHAR missing_path[MAX_PATH];
    wcscpy(file_path, temp_dir);
    wcscat(file_path, L"zero_factory137_oplock.bin");
    wcscpy(sibling_path, temp_dir);
    wcscat(sibling_path, L"zero_factory137_sibling.bin");
    wcscpy(missing_path, temp_dir);
    wcscat(missing_path, L"zero_factory137_nonexistent.bin");
    DeleteFileW(missing_path);

    HANDLE hf = CreateFileW(
        file_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    const char payload[] = "factory137-oplock-payload";
    CHECK(WriteFile(hf, payload, (DWORD)(sizeof(payload) - 1), &written, NULL));
    CHECK(CloseHandle(hf));

    HANDLE hsib = CreateFileW(
        sibling_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ,
        NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hsib != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(hsib, payload, (DWORD)(sizeof(payload) - 1), &written, NULL));
    CHECK(CloseHandle(hsib));

    {
        // Guard & negative #189 probes.
        OplockProviderObj *op = NULL;
        CHECK(pSHCreateOplockProvider(NULL, (void **)&op) == HR_POINTER);
        CHECK(pSHCreateOplockProvider(&k_IID_IOplockProvider, NULL) == HR_POINTER);
        CHECK(pSHCreateOplockProvider(&k_IID_IOplockProvider, (void **)ro_page) == HR_POINTER);
        CHECK(pSHCreateOplockProvider((const GUID *)(noaccess_page - 8), (void **)&op) == HR_POINTER);
        CHECK(pSHCreateOplockProvider(&k_IID_IClassFactory, (void **)&op) == HR_NOINTERFACE);
        CHECK(pSHCreateOplockProvider(&k_IID_IOplockProvider, (void **)&op) == HR_OK);
        CHECK(op != NULL);

        // Prepare unterminated wide string hitting PAGE_NOACCESS guard page.
        WCHAR *guard_path = (WCHAR *)(noaccess_page - 12);
        guard_path[0] = L'C';
        guard_path[1] = L':';
        guard_path[2] = L'\\';
        guard_path[3] = L'a';
        guard_path[4] = L'b';
        guard_path[5] = L'c'; // next WCHAR lies in PAGE_NOACCESS

        // Unaligned valid drive path.
        unsigned char path_raw[MAX_PATH * 2 + 4];
        size_t path_bytes = (wcslen(file_path) + 1) * sizeof(WCHAR);
        memcpy(path_raw + 1, file_path, path_bytes);
        LPCWSTR unaligned_path = (LPCWSTR)(path_raw + 1);

        // CanProduceOplock checks.
        CHECK(op->vtbl->CanProduceOplock(op, NULL) == HR_INVALIDARG);
        CHECK(op->vtbl->CanProduceOplock(op, L"\\\\server\\share\\x.bin") == HR_INVALIDARG);
        CHECK(op->vtbl->CanProduceOplock(op, L"relative\\x.bin") == HR_INVALIDARG);
        CHECK(op->vtbl->CanProduceOplock(op, guard_path) == HR_POINTER);
        CHECK(op->vtbl->CanProduceOplock(op, unaligned_path) == HR_OK);

        // Idle state behavior.
        HANDLE dup_ev = NULL;
        CHECK(op->vtbl->GetDuplicateOplockHandle(op, &dup_ev) == HR_INVALID_STATE);
        CHECK(op->vtbl->GetDuplicateOplockHandle(op, NULL) == HR_POINTER);
        CHECK(op->vtbl->GetDuplicateOplockHandle(op, (HANDLE *)ro_page) == HR_POINTER);
        CHECK(op->vtbl->RelinquishOplock(op) == HR_OK);

        // RequestOplock negative paths keep state Idle.
        CHECK(op->vtbl->RequestOplock(op, NULL, 0, NULL) == HR_FALSE);
        CHECK(op->vtbl->RequestOplock(op, L"\\\\server\\share\\x.bin", 0, NULL) == HR_FALSE);
        CHECK(op->vtbl->RequestOplock(op, L"relative.bin", 0, NULL) == HR_FALSE);
        CHECK(op->vtbl->RequestOplock(op, guard_path, 0, NULL) == HR_POINTER);
        CHECK(op->vtbl->RequestOplock(op, missing_path, 0, NULL) == HR_FILE_NOT_FOUND);
        CHECK(op->vtbl->RequestOplock(op, unaligned_path, 0, noaccess_page) == HR_POINTER);

        // Non-executable / synthetic-builtin callback targets rejected with E_POINTER.
        WeakSourceVtbl bad_rw_cb_vtbl = {
            (HRESULT (WINAPI *)(void *, const GUID *, void **))(void *)guard_region,
            cb_addref,
            cb_release,
            cb_get_weak,
        };
        WeakSourceVtbl bad_builtin_cb_vtbl = {
            (HRESULT (WINAPI *)(void *, const GUID *, void **))(void *)pGetScaleFactorForDevice,
            cb_addref,
            cb_release,
            cb_get_weak,
        };
        MockWeakRef weak_obj = { &k_weak_vtbl, 1, NULL, -1, -1, -1 };
        MockOplockCallback bad_rw_cb = { &bad_rw_cb_vtbl, 1, 1, &weak_obj, NULL, 0, 0 };
        MockOplockCallback bad_builtin_cb = { &bad_builtin_cb_vtbl, 1, 1, &weak_obj, NULL, 0, 0 };
        CHECK(op->vtbl->RequestOplock(op, unaligned_path, 0, &bad_rw_cb) == HR_POINTER);
        CHECK(op->vtbl->RequestOplock(op, unaligned_path, 0, &bad_builtin_cb) == HR_POINTER);
        CHECK(bad_rw_cb.refs == 1 && bad_builtin_cb.refs == 1 && weak_obj.refs == 1);

        // Conflicting existing opens prevent granting a dummy oplock and keep state Idle.
        HANDLE h_writer = CreateFileW(
            file_path, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h_writer != INVALID_HANDLE_VALUE);
        CHECK(op->vtbl->RequestOplock(op, unaligned_path, 0, NULL) == HR_OPLOCK_NOT_GRANTED);
        HANDLE h_r_with_w = CreateFileW(
            file_path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
            NULL, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, NULL);
        CHECK(h_r_with_w != INVALID_HANDLE_VALUE);
        CHECK(op->vtbl->RequestOplockOnHandle(op, h_r_with_w, NULL) == HR_OPLOCK_NOT_GRANTED);
        CHECK(CloseHandle(h_r_with_w));
        CHECK(CloseHandle(h_writer));

        HANDLE h_excl = CreateFileW(
            file_path, GENERIC_READ, 0,
            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h_excl != INVALID_HANDLE_VALUE);
        CHECK(op->vtbl->RequestOplock(op, unaligned_path, 0, NULL) == HR_SHARING_VIOLATION);
        CHECK(CloseHandle(h_excl));

        // Callback without IWeakReferenceSource fails E_NOINTERFACE and stays Idle.
        MockOplockCallback bad_cb = { &k_cb_vtbl, 1, 0, &weak_obj, NULL, 0, 0 };
        CHECK(op->vtbl->RequestOplock(op, unaligned_path, 0, &bad_cb) == HR_NOINTERFACE);
        CHECK(bad_cb.refs == 1 && weak_obj.refs == 1);

        // Positive RequestOplock with weak callback + reentry during GetWeakReference.
        MockOplockCallback good_cb = { &k_cb_vtbl, 1, 1, &weak_obj, op, -1, -1 };
        CHECK(op->vtbl->RequestOplock(op, unaligned_path, REQUEST_OPLOCK_OPEN_REPARSE_POINT, &good_cb) == HR_OK);
        CHECK(good_cb.reenter_relinquish_hr == HR_INVALID_STATE);
        CHECK(good_cb.reenter_dup_hr == HR_INVALID_STATE);
        CHECK(good_cb.refs == 1);
        CHECK(weak_obj.refs == 2);

        // Duplicate request while Active -> ERROR_INVALID_STATE.
        CHECK(op->vtbl->RequestOplock(op, unaligned_path, 0, NULL) == HR_INVALID_STATE);

        // GetDuplicateOplockHandle into unaligned buffer with sentinel bytes.
        unsigned char h_raw[10];
        memset(h_raw, 0xA5, sizeof(h_raw));
        HANDLE *unaligned_h = (HANDLE *)(h_raw + 1);
        CHECK(op->vtbl->GetDuplicateOplockHandle(op, unaligned_h) == HR_OK);
        memcpy(&dup_ev, h_raw + 1, sizeof(HANDLE));
        CHECK(dup_ev != NULL && dup_ev != INVALID_HANDLE_VALUE);
        CHECK(h_raw[0] == 0xA5 && h_raw[9] == 0xA5);
        CHECK(WaitForSingleObject(dup_ev, 0) == WAIT_TIMEOUT);
        CHECK(CloseHandle(dup_ev));

        // RelinquishOplock with callback reentry inside weak_release.
        weak_obj.reenter_prov = op;
        CHECK(op->vtbl->RelinquishOplock(op) == HR_OK);
        CHECK(weak_obj.reenter_relinquish_hr == HR_OK);
        CHECK(weak_obj.reenter_dup_hr == HR_INVALID_STATE);
        CHECK(weak_obj.refs == 1);

        // Terminal Relinquished state checks.
        CHECK(op->vtbl->RelinquishOplock(op) == HR_OK);
        CHECK(op->vtbl->GetDuplicateOplockHandle(op, &dup_ev) == HR_INVALID_STATE);
        CHECK(op->vtbl->RequestOplock(op, unaligned_path, 0, NULL) == HR_INVALID_STATE);
        CHECK(op->vtbl->Release(op) == 0);
    }

    // Genuine in-process lease breaking on conflicting guest opens + event signalling.
    {
        OplockProviderObj *op_brk = NULL;
        CHECK(pSHCreateOplockProvider(&k_IID_IOplockProvider, (void **)&op_brk) == HR_OK);

        MockWeakRef weak_brk = { &k_weak_vtbl, 1, NULL, -1, -1, -1 };
        MockOplockCallback cb_brk = { &k_cb_vtbl, 1, 1, &weak_brk, NULL, 0, 0 };
        CHECK(op_brk->vtbl->RequestOplock(op_brk, file_path, 0, &cb_brk) == HR_OK);
        CHECK(cb_brk.refs == 1 && weak_brk.refs == 2);

        // Multiple private-backed duplicate handles; closing one leaves the other live.
        HANDLE ev_a = NULL;
        HANDLE ev_b = NULL;
        CHECK(op_brk->vtbl->GetDuplicateOplockHandle(op_brk, &ev_a) == HR_OK);
        CHECK(op_brk->vtbl->GetDuplicateOplockHandle(op_brk, &ev_b) == HR_OK);
        CHECK(ev_a != NULL && ev_b != NULL && ev_a != ev_b);
        CHECK(WaitForSingleObject(ev_a, 0) == WAIT_TIMEOUT);
        CHECK(CloseHandle(ev_a));
        CHECK(WaitForSingleObject(ev_b, 0) == WAIT_TIMEOUT);

        // Non-conflicting shared read does NOT break an RH oplock.
        HANDLE h_shared_r = CreateFileW(
            file_path, GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h_shared_r != INVALID_HANDLE_VALUE);
        CHECK(WaitForSingleObject(ev_b, 0) == WAIT_TIMEOUT);
        CHECK(weak_brk.refs == 2);
        CHECK(CloseHandle(h_shared_r));

        // Conflicting exclusive writer open breaks the oplock BEFORE sharing checks,
        // signals the event, and invokes unlocked weak Release with safe reentry.
        weak_brk.reenter_prov = op_brk;
        HANDLE h_conflict_w = CreateFileW(
            file_path, GENERIC_WRITE, 0,
            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h_conflict_w != INVALID_HANDLE_VALUE);
        CHECK(WaitForSingleObject(ev_b, 0) == WAIT_OBJECT_0);
        CHECK(weak_brk.reenter_dup_hr == HR_OK);
        CHECK(weak_brk.reenter_dup_signaled == 1);
        CHECK(weak_brk.reenter_relinquish_hr == HR_OK);
        CHECK(weak_brk.refs == 1);

        CHECK(CloseHandle(h_conflict_w));
        CHECK(CloseHandle(ev_b));
        CHECK(op_brk->vtbl->Release(op_brk) == 0);
    }

    // RequestOplockOnHandle & RequestOplockWithoutActivityInFolder + folder-activity break.
    {
        OplockProviderObj *op2 = NULL;
        CHECK(pSHCreateOplockProvider(&k_IID_IOplockProvider, (void **)&op2) == HR_OK);

        CHECK(op2->vtbl->RequestOplockOnHandle(op2, NULL, NULL) == HR_INVALID_HANDLE);
        CHECK(op2->vtbl->RequestOplockOnHandle(op2, INVALID_HANDLE_VALUE, NULL) == HR_INVALID_HANDLE);
        HANDLE non_file_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(non_file_ev != NULL);
        CHECK(op2->vtbl->RequestOplockOnHandle(op2, non_file_ev, NULL) == HR_INVALID_HANDLE);
        CHECK(op2->vtbl->RequestOplockWithoutActivityInFolder(op2, non_file_ev, NULL) == HR_INVALID_HANDLE);
        CHECK(CloseHandle(non_file_ev));

        HANDLE h_read = CreateFileW(
            file_path, GENERIC_READ, FILE_SHARE_READ,
            NULL, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, NULL);
        CHECK(h_read != INVALID_HANDLE_VALUE);
        MockWeakRef weak2 = { &k_weak_vtbl, 1, NULL, 0, 0, -1 };
        MockOplockCallback cb2 = { &k_cb_vtbl, 1, 1, &weak2, NULL, 0, 0 };
        CHECK(op2->vtbl->RequestOplockWithoutActivityInFolder(op2, h_read, &cb2) == HR_OK);
        CHECK(CloseHandle(h_read)); // provider privately retains FileObj
        CHECK(cb2.refs == 1 && weak2.refs == 2);

        HANDLE dup_folder_ev = NULL;
        CHECK(op2->vtbl->GetDuplicateOplockHandle(op2, &dup_folder_ev) == HR_OK);
        CHECK(dup_folder_ev != NULL && dup_folder_ev != INVALID_HANDLE_VALUE);
        CHECK(WaitForSingleObject(dup_folder_ev, 0) == WAIT_TIMEOUT);

        // Read-only sibling open does not trigger folder-activity break.
        HANDLE h_sib_r = CreateFileW(
            sibling_path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h_sib_r != INVALID_HANDLE_VALUE);
        CHECK(WaitForSingleObject(dup_folder_ev, 0) == WAIT_TIMEOUT);
        CHECK(CloseHandle(h_sib_r));

        // Mutating sibling open in the same directory breaks the folder oplock.
        HANDLE h_sib_w = CreateFileW(
            sibling_path, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h_sib_w != INVALID_HANDLE_VALUE);
        CHECK(WaitForSingleObject(dup_folder_ev, 0) == WAIT_OBJECT_0);
        CHECK(weak2.refs == 1);
        CHECK(CloseHandle(h_sib_w));

        // Duplicating handle while Broken (before Relinquish/Release) yields signaled event.
        HANDLE dup_after_break = NULL;
        CHECK(op2->vtbl->GetDuplicateOplockHandle(op2, &dup_after_break) == HR_OK);
        CHECK(dup_after_break != NULL && WaitForSingleObject(dup_after_break, 0) == WAIT_OBJECT_0);
        CHECK(CloseHandle(dup_after_break));
        CHECK(CloseHandle(dup_folder_ev));

        // Final Release without explicit RelinquishOplock cleans up cleanly.
        CHECK(op2->vtbl->Release(op2) == 0);
        CHECK(weak2.refs == 1);
    }

    // ------------------------------------------------------------------
    // 3. #227 RegisterScaleChangeSink + SetDesignModeScaleFactor + Revoke
    // ------------------------------------------------------------------
    {
        MockScaleSink sink0 = { &k_sink_vtbl, 1, 0, 0, pRevokeScaleChangeNotifications, 0, 0, -1, NULL, 0 };
        MockScaleSink sink1 = { &k_sink_vtbl, 1, 0, 0, NULL, 1, 0, 0, NULL, 0 };
        MockScaleSink bad_sink_null_slot = { &k_null_slot3_vtbl, 1, 0, 0, NULL, 0, 0, 0, NULL, 0 };
        void *bad_sink_guard_vtbl = noaccess_page;

        // Non-executable / synthetic-builtin vtable slot checks.
        ScaleSinkVtbl rw_slot3_vtbl = {
            sink_qi, sink_addref, sink_release,
            (HRESULT (WINAPI *)(void *, UINT))(void *)guard_region,
        };
        ScaleSinkVtbl ro_slot3_vtbl = {
            sink_qi, sink_addref, sink_release,
            (HRESULT (WINAPI *)(void *, UINT))(void *)ro_page,
        };
        ScaleSinkVtbl noacc_slot3_vtbl = {
            sink_qi, sink_addref, sink_release,
            (HRESULT (WINAPI *)(void *, UINT))(void *)noaccess_page,
        };
        ScaleSinkVtbl builtin_slot3_vtbl = {
            sink_qi, sink_addref, sink_release,
            (HRESULT (WINAPI *)(void *, UINT))(void *)pGetScaleFactorForDevice,
        };
        ScaleSinkVtbl rw_addref_vtbl = {
            sink_qi,
            (ULONG (WINAPI *)(void *))(void *)guard_region,
            sink_release,
            sink_changed,
        };
        MockScaleSink bad_rw = { &rw_slot3_vtbl, 1, 0, 0, NULL, 0, 0, 0, NULL, 0 };
        MockScaleSink bad_ro = { &ro_slot3_vtbl, 1, 0, 0, NULL, 0, 0, 0, NULL, 0 };
        MockScaleSink bad_noacc = { &noacc_slot3_vtbl, 1, 0, 0, NULL, 0, 0, 0, NULL, 0 };
        MockScaleSink bad_builtin = { &builtin_slot3_vtbl, 1, 0, 0, NULL, 0, 0, 0, NULL, 0 };
        MockScaleSink bad_addref = { &rw_addref_vtbl, 1, 0, 0, NULL, 0, 0, 0, NULL, 0 };

        unsigned char c0_raw[6];
        unsigned char c1_raw[6];
        memset(c0_raw, 0xCC, sizeof(c0_raw));
        memset(c1_raw, 0xDD, sizeof(c1_raw));
        DWORD *c0_ptr = (DWORD *)(c0_raw + 1);
        DWORD *c1_ptr = (DWORD *)(c1_raw + 1);
        DWORD init_val = 0x12345678u;
        memcpy(c0_raw + 1, &init_val, sizeof(DWORD));

        // Negative & guard-page & executable-slot checks.
        CHECK(pRegisterScaleChangeSink(0, &sink0, NULL) == HR_POINTER);
        CHECK(pRegisterScaleChangeSink(0, &sink0, (DWORD *)noaccess_page) == HR_POINTER);
        CHECK(pRegisterScaleChangeSink(0, &sink0, (DWORD *)ro_page) == HR_POINTER);
        CHECK(pRegisterScaleChangeSink(-1, &sink0, c0_ptr) == HR_INVALIDARG);
        DWORD zero_check = 1;
        memcpy(&zero_check, c0_raw + 1, sizeof(DWORD));
        CHECK(zero_check == 0 && c0_raw[0] == 0xCC && c0_raw[5] == 0xCC);
        CHECK(pRegisterScaleChangeSink(2, &sink0, c0_ptr) == HR_INVALIDARG);
        CHECK(pRegisterScaleChangeSink(0, NULL, c0_ptr) == HR_POINTER);
        CHECK(pRegisterScaleChangeSink(0, noaccess_page, c0_ptr) == HR_POINTER);
        CHECK(pRegisterScaleChangeSink(0, &bad_sink_guard_vtbl, c0_ptr) == HR_POINTER);
        CHECK(pRegisterScaleChangeSink(0, &bad_sink_null_slot, c0_ptr) == HR_POINTER);
        CHECK(pRegisterScaleChangeSink(0, &bad_rw, c0_ptr) == HR_POINTER);
        CHECK(pRegisterScaleChangeSink(0, &bad_ro, c0_ptr) == HR_POINTER);
        CHECK(pRegisterScaleChangeSink(0, &bad_noacc, c0_ptr) == HR_POINTER);
        CHECK(pRegisterScaleChangeSink(0, &bad_builtin, c0_ptr) == HR_POINTER);
        CHECK(pRegisterScaleChangeSink(0, &bad_addref, c0_ptr) == HR_POINTER);
        CHECK(sink0.refs == 1 && bad_sink_null_slot.refs == 1);
        CHECK(bad_rw.refs == 1 && bad_ro.refs == 1 && bad_noacc.refs == 1 &&
              bad_builtin.refs == 1 && bad_addref.refs == 1);

        // Positive registrations on DEVICE_PRIMARY (0) and DEVICE_IMMERSIVE (1).
        CHECK(pRegisterScaleChangeSink(0, &sink0, c0_ptr) == HR_OK);
        CHECK(pRegisterScaleChangeSink(1, &sink1, c1_ptr) == HR_OK);
        DWORD cookie0 = 0, cookie1 = 0;
        memcpy(&cookie0, c0_raw + 1, sizeof(DWORD));
        memcpy(&cookie1, c1_raw + 1, sizeof(DWORD));
        CHECK(cookie0 != 0 && cookie1 != 0 && cookie0 != cookie1);
        CHECK(c0_raw[0] == 0xCC && c0_raw[5] == 0xCC);
        CHECK(c1_raw[0] == 0xDD && c1_raw[5] == 0xDD);
        CHECK(sink0.refs == 2 && sink1.refs == 2);

        // Pick distinct scale values regardless of host DPI (1x or Retina 2x).
        int initial_scale = pGetScaleFactorForDevice(0);
        UINT next_scale = (initial_scale == 200) ? 150u : 200u;
        UINT third_scale = (next_scale == 200u) ? 125u : 200u;

        // First scale change notifies both device sinks; repeat is a no-op.
        CHECK(pSetDesignModeScaleFactor(0, next_scale) == HR_OK);
        CHECK(sink0.calls == 1 && sink0.last_scale == next_scale);
        CHECK(sink1.calls == 1 && sink1.last_scale == next_scale);
        CHECK(pSetDesignModeScaleFactor(0, next_scale) == HR_OK);
        CHECK(sink0.calls == 1 && sink1.calls == 1);

        // Wrong-device revoke fails without removing the registration.
        CHECK(pRevokeScaleChangeNotifications(1, cookie0) == HR_INVALIDARG);
        CHECK(sink0.refs == 2);

        // Reentrant self-revoke inside ScaleChanged on sink0.
        sink0.self_revoke_cookie = cookie0;
        CHECK(pSetDesignModeScaleFactor(0, third_scale) == HR_OK);
        CHECK(sink0.calls == 2 && sink0.last_scale == third_scale);
        CHECK(sink0.self_revoke_hr == HR_OK);
        CHECK(sink0.refs == 1);
        CHECK(sink1.calls == 2 && sink1.last_scale == third_scale);
        CHECK(pRevokeScaleChangeNotifications(0, cookie0) == HR_INVALIDARG);

        // Revoke sink1 cleanly; subsequent scale change notifies neither.
        CHECK(pRevokeScaleChangeNotifications(1, cookie1) == HR_OK);
        CHECK(sink1.refs == 1);
        CHECK(pRevokeScaleChangeNotifications(1, cookie1) == HR_INVALIDARG);

        // Reentrant cross-revoke (sinkA on dev 0 revokes sinkB on dev 1 during dispatch)
        // and generation-aware dispatch (newer scale supersedes stale outer delivery).
        MockScaleSink sinkA = {
            &k_sink_vtbl, 1, 0, 0,
            pRevokeScaleChangeNotifications, 1, 0, -1,
            pSetDesignModeScaleFactor, 0
        };
        MockScaleSink sinkB = { &k_sink_vtbl, 1, 0, 0, NULL, 1, 0, 0, NULL, 0 };
        DWORD cA = 0, cB = 0;
        CHECK(pRegisterScaleChangeSink(0, &sinkA, &cA) == HR_OK);
        CHECK(pRegisterScaleChangeSink(1, &sinkB, &cB) == HR_OK);
        CHECK(sinkA.refs == 2 && sinkB.refs == 2);

        sinkA.self_revoke_dev = 1;
        sinkA.self_revoke_cookie = cB;
        CHECK(pSetDesignModeScaleFactor(0, 175u) == HR_OK);
        CHECK(sinkA.calls == 1 && sinkA.last_scale == 175u);
        CHECK(sinkA.self_revoke_hr == HR_OK);
        CHECK(sinkB.calls == 0 && sinkB.refs == 1);

        // Re-register sinkB and trigger reentrant scale update (150 -> 225):
        // sinkB must receive only 225 and never the superseded 150.
        CHECK(pRegisterScaleChangeSink(1, &sinkB, &cB) == HR_OK);
        sinkA.calls = 0;
        sinkB.calls = 0;
        sinkA.reenter_scale = 225u;
        CHECK(pSetDesignModeScaleFactor(0, 150u) == HR_OK);
        CHECK(sinkA.calls == 2 && sinkA.last_scale == 225u);
        CHECK(sinkB.calls == 1 && sinkB.last_scale == 225u);

        CHECK(pRevokeScaleChangeNotifications(0, cA) == HR_OK);
        CHECK(pRevokeScaleChangeNotifications(1, cB) == HR_OK);
        CHECK(sinkA.refs == 1 && sinkB.refs == 1);

        CHECK(pSetDesignModeScaleFactor(0, (UINT)initial_scale) == HR_OK);
        CHECK(sink0.calls == 2 && sink1.calls == 2);
    }

    CHECK(DeleteFileW(file_path));
    CHECK(DeleteFileW(sibling_path));
    CHECK(VirtualFree(guard_region, 0, MEM_RELEASE));
    puts("PASS zero_factory137");
    return 0;
}
