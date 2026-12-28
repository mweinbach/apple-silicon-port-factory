// Dynamic Win64 guest test for verified guest-local combase.dll cleanup-flag
// exports replacing Wine 12 stubs in db/wine12_exports.tsv:
//   - SetCleanupFlag   (Win10 10.0.10240 #466 RVA 0xcd6f0; Win11 10.0.26100 #567 RVA 0x177690)
//   - ClearCleanupFlag (Win10 10.0.10240 #172 RVA 0xcd700; Win11 10.0.26100 #251 RVA 0x179780)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define G_COINIT_MTA                    0x0u
#define G_COINIT_STA                    0x2u
#define G_ROTFLAGS_REGISTRATIONKEEPSALIVE 0x1u
#define G_CLEANUP_FLAG_ROT              0x1u
#define G_CLEANUP_FLAG_PAT_EXT          0x2u

#define G_S_OK                          ((HRESULT)0x00000000L)
#define G_S_FALSE                       ((HRESULT)0x00000001L)
#define G_E_NOINTERFACE                 ((HRESULT)0x80004002L)
#define G_E_POINTER                     ((HRESULT)0x80004003L)

typedef void (WINAPI *fn_SetCleanupFlag)(DWORD);
typedef void (WINAPI *fn_ClearCleanupFlag)(DWORD);
typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *, DWORD);
typedef void (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_GetRunningObjectTable)(DWORD, void **);
typedef void (WINAPI *fn_DestroyRunningObjectTable)(void);
typedef HRESULT (WINAPI *fn_CreateItemMoniker)(const WCHAR *, const WCHAR *, void **);

typedef HRESULT (WINAPI *fn_IUnknown_QueryInterface)(void *, const GUID *, void **);
typedef ULONG (WINAPI *fn_IUnknown_AddRef)(void *);
typedef ULONG (WINAPI *fn_IUnknown_Release)(void *);
typedef HRESULT (WINAPI *fn_IROT_Register)(void *, DWORD, void *, void *, DWORD *);
typedef HRESULT (WINAPI *fn_IROT_IsRunning)(void *, void *);

static const GUID G_IID_IUNKNOWN = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};

static fn_SetCleanupFlag g_pSetCleanupFlag = NULL;
static fn_ClearCleanupFlag g_pClearCleanupFlag = NULL;

typedef struct GuestTrackVtbl {
    fn_IUnknown_QueryInterface QueryInterface;
    fn_IUnknown_AddRef AddRef;
    fn_IUnknown_Release Release;
} GuestTrackVtbl;

typedef struct GuestTrackObj {
    const GuestTrackVtbl *lpVtbl;
    volatile LONG refs;
    int reentrant_toggle;
    volatile LONG reentrant_ran;
} GuestTrackObj;

static HRESULT WINAPI guest_track_qi(void *self, const GUID *riid, void **ppv) {
    if (ppv == NULL) {
        return G_E_POINTER;
    }
    *ppv = NULL;
    if (riid == NULL) {
        return G_E_POINTER;
    }
    if (memcmp(riid, &G_IID_IUNKNOWN, sizeof(GUID)) == 0) {
        GuestTrackObj *obj = (GuestTrackObj *)self;
        InterlockedIncrement(&obj->refs);
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI guest_track_addref(void *self) {
    GuestTrackObj *obj = (GuestTrackObj *)self;
    return (ULONG)InterlockedIncrement(&obj->refs);
}

static ULONG WINAPI guest_track_release(void *self) {
    GuestTrackObj *obj = (GuestTrackObj *)self;
    LONG after = InterlockedDecrement(&obj->refs);
    if (obj->reentrant_toggle) {
        g_pSetCleanupFlag(0x80u);
        g_pClearCleanupFlag(0x80u);
        InterlockedIncrement(&obj->reentrant_ran);
    }
    return (ULONG)after;
}

static const GuestTrackVtbl g_track_vtbl = {
    guest_track_qi,
    guest_track_addref,
    guest_track_release
};

static void init_track_obj(GuestTrackObj *obj, int reentrant_toggle) {
    memset(obj, 0, sizeof(*obj));
    obj->lpVtbl = &g_track_vtbl;
    obj->refs = 1;
    obj->reentrant_toggle = reentrant_toggle;
    obj->reentrant_ran = 0;
}

static ULONG call_com_release(void *iface) {
    void **vtbl = *(void ***)iface;
    fn_IUnknown_Release fn = (fn_IUnknown_Release)vtbl[2];
    return fn(iface);
}

static HRESULT call_rot_register(
    void *rot,
    DWORD flags,
    void *obj,
    void *moniker,
    DWORD *cookie
) {
    void **vtbl = *(void ***)rot;
    fn_IROT_Register fn = (fn_IROT_Register)vtbl[3];
    return fn(rot, flags, obj, moniker, cookie);
}

static HRESULT call_rot_is_running(void *rot, void *moniker) {
    void **vtbl = *(void ***)rot;
    fn_IROT_IsRunning fn = (fn_IROT_IsRunning)vtbl[5];
    return fn(rot, moniker);
}

typedef struct MtaHolderArgs {
    fn_CoInitializeEx pCoInitializeEx;
    fn_CoUninitialize pCoUninitialize;
    HANDLE ready_evt;
    HANDLE stop_evt;
    HRESULT init_hr;
} MtaHolderArgs;

static DWORD WINAPI mta_holder_proc(LPVOID param) {
    MtaHolderArgs *a = (MtaHolderArgs *)param;
    a->init_hr = a->pCoInitializeEx(NULL, G_COINIT_MTA);
    SetEvent(a->ready_evt);
    if (a->init_hr != G_S_OK) {
        return 1u;
    }
    WaitForSingleObject(a->stop_evt, INFINITE);
    a->pCoUninitialize();
    return 0u;
}

typedef struct StressArgs {
    DWORD mask;
} StressArgs;

static DWORD WINAPI cleanup_flag_stress_proc(LPVOID param) {
    StressArgs *a = (StressArgs *)param;
    for (int i = 0; i < 2000; ++i) {
        g_pSetCleanupFlag(a->mask);
        g_pClearCleanupFlag(a->mask);
    }
    return 0u;
}

int main(void) {
    /* Probe candidate combase.dll exports first. */
    HMODULE combase = LoadLibraryW(L"combase.dll");
    CHECK(combase != NULL);
    GET(combase, fn_SetCleanupFlag, SetCleanupFlag);
    GET(combase, fn_ClearCleanupFlag, ClearCleanupFlag);
    g_pSetCleanupFlag = pSetCleanupFlag;
    g_pClearCleanupFlag = pClearCleanupFlag;

    /* Pre-COM-init sanity probe on candidate exports. */
    pSetCleanupFlag(0u);
    pClearCleanupFlag(0u);
    pSetCleanupFlag(0x80u);
    pClearCleanupFlag(0x80u);

    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(ole32 != NULL);
    GET(ole32, fn_CoInitializeEx, CoInitializeEx);
    GET(ole32, fn_CoUninitialize, CoUninitialize);
    GET(ole32, fn_GetRunningObjectTable, GetRunningObjectTable);
    GET(ole32, fn_DestroyRunningObjectTable, DestroyRunningObjectTable);
    GET(ole32, fn_CreateItemMoniker, CreateItemMoniker);

    /* Hold an MTA apartment on a helper thread so STA CoUninitialize exercises
     * combase!FinishShutdown (CleanROTForApartment) before ProcessUninitialize. */
    MtaHolderArgs mta;
    memset(&mta, 0, sizeof(mta));
    mta.pCoInitializeEx = pCoInitializeEx;
    mta.pCoUninitialize = pCoUninitialize;
    mta.ready_evt = CreateEventW(NULL, TRUE, FALSE, NULL);
    mta.stop_evt = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(mta.ready_evt != NULL && mta.stop_evt != NULL);

    HANDLE mta_thread = CreateThread(NULL, 0, mta_holder_proc, &mta, 0, NULL);
    CHECK(mta_thread != NULL);
    CHECK(WaitForSingleObject(mta.ready_evt, INFINITE) == WAIT_OBJECT_0);
    CHECK(mta.init_hr == G_S_OK);

    GuestTrackObj obj1, obj2, obj3, obj4, obj_reent;
    init_track_obj(&obj1, 0);
    init_track_obj(&obj2, 0);
    init_track_obj(&obj3, 0);
    init_track_obj(&obj4, 0);
    init_track_obj(&obj_reent, 1);

    void *rot = NULL;
    void *mk = NULL;
    DWORD cookie = 0;

    /* 1. Default lifecycle: GetRunningObjectTable creates ROT -> sets bit 1;
     *    STA CoUninitialize runs CleanROTForApartment and releases obj1. */
    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    CHECK(pGetRunningObjectTable(0u, &rot) == G_S_OK && rot != NULL);
    CHECK(pCreateItemMoniker(L"!", L"com150_probe_1", &mk) == G_S_OK && mk != NULL);
    CHECK(call_rot_is_running(rot, mk) == G_S_FALSE);
    cookie = 0;
    CHECK(call_rot_register(rot, G_ROTFLAGS_REGISTRATIONKEEPSALIVE, &obj1, mk, &cookie) == G_S_OK);
    CHECK(cookie != 0 && obj1.refs == 2);
    CHECK(call_rot_is_running(rot, mk) == G_S_OK);
    call_com_release(mk);
    call_com_release(rot);
    pCoUninitialize();
    CHECK(obj1.refs == 1);

    /* 2. ClearCleanupFlag(1) suppresses FinishShutdown ROT cleanup; setting
     *    unrelated bits (bit 2, bit 6) must not re-enable bit 1. */
    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    rot = NULL;
    mk = NULL;
    CHECK(pGetRunningObjectTable(0u, &rot) == G_S_OK && rot != NULL);
    CHECK(pCreateItemMoniker(L"!", L"com150_probe_2", &mk) == G_S_OK && mk != NULL);
    cookie = 0;
    CHECK(call_rot_register(rot, G_ROTFLAGS_REGISTRATIONKEEPSALIVE, &obj2, mk, &cookie) == G_S_OK);
    CHECK(cookie != 0 && obj2.refs == 2);
    pClearCleanupFlag(G_CLEANUP_FLAG_ROT);
    pSetCleanupFlag(G_CLEANUP_FLAG_PAT_EXT | 0x40u);
    call_com_release(mk);
    call_com_release(rot);
    pCoUninitialize();
    CHECK(obj2.refs == 2);

    /* 3. While ROT singleton already exists, subsequent GetRunningObjectTable
     *    does not re-set bit 1, so obj3 and obj_reent also survive FinishShutdown. */
    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    rot = NULL;
    mk = NULL;
    CHECK(pGetRunningObjectTable(0u, &rot) == G_S_OK && rot != NULL);
    CHECK(pCreateItemMoniker(L"!", L"com150_probe_3", &mk) == G_S_OK && mk != NULL);
    cookie = 0;
    CHECK(call_rot_register(rot, G_ROTFLAGS_REGISTRATIONKEEPSALIVE, &obj3, mk, &cookie) == G_S_OK);
    CHECK(cookie != 0 && obj3.refs == 2);
    call_com_release(mk);

    mk = NULL;
    CHECK(pCreateItemMoniker(L"!", L"com150_probe_reent", &mk) == G_S_OK && mk != NULL);
    cookie = 0;
    CHECK(call_rot_register(rot, G_ROTFLAGS_REGISTRATIONKEEPSALIVE, &obj_reent, mk, &cookie) == G_S_OK);
    CHECK(cookie != 0 && obj_reent.refs == 2);
    call_com_release(mk);
    call_com_release(rot);
    pCoUninitialize();
    CHECK(obj3.refs == 2);
    CHECK(obj_reent.refs == 2);

    /* 4. SetCleanupFlag(1) re-enables FinishShutdown for the current STA only;
     *    ClearCleanupFlag(~1) clears all other bits without disturbing bit 1. */
    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    rot = NULL;
    mk = NULL;
    CHECK(pGetRunningObjectTable(0u, &rot) == G_S_OK && rot != NULL);
    CHECK(pCreateItemMoniker(L"!", L"com150_probe_4", &mk) == G_S_OK && mk != NULL);
    cookie = 0;
    CHECK(call_rot_register(rot, G_ROTFLAGS_REGISTRATIONKEEPSALIVE, &obj4, mk, &cookie) == G_S_OK);
    CHECK(cookie != 0 && obj4.refs == 2);
    pSetCleanupFlag(G_CLEANUP_FLAG_ROT);
    pClearCleanupFlag(~G_CLEANUP_FLAG_ROT);
    call_com_release(mk);
    call_com_release(rot);
    pCoUninitialize();
    CHECK(obj4.refs == 1);
    CHECK(obj2.refs == 2);
    CHECK(obj3.refs == 2);
    CHECK(obj_reent.refs == 2);

    /* 5. Uninitialize the last COM apartment (MTA holder) -> ProcessUninitialize
     *    sees bit 1, invokes DestroyRunningObjectTable outside locks, releases
     *    obj2/obj3/obj_reent (running reentrant Release callback safely), and
     *    clears bit 1 + resets ROT singleton state. */
    pSetCleanupFlag(G_CLEANUP_FLAG_PAT_EXT);
    CHECK(SetEvent(mta.stop_evt) == TRUE);
    CHECK(WaitForSingleObject(mta_thread, INFINITE) == WAIT_OBJECT_0);
    DWORD mta_exit = 99u;
    CHECK(GetExitCodeThread(mta_thread, &mta_exit) == TRUE && mta_exit == 0u);
    CHECK(CloseHandle(mta_thread) == TRUE);
    CHECK(CloseHandle(mta.ready_evt) == TRUE);
    CHECK(CloseHandle(mta.stop_evt) == TRUE);

    CHECK(obj2.refs == 1);
    CHECK(obj3.refs == 1);
    CHECK(obj_reent.refs == 1);
    CHECK(obj_reent.reentrant_ran == 1);

    /* 6. Post-ProcessUninitialize GetRunningObjectTable recreates ROT and sets
     *    bit 1 again; direct DestroyRunningObjectTable drops entries & clears bit 1. */
    GuestTrackObj obj5, obj6, obj7;
    init_track_obj(&obj5, 0);
    init_track_obj(&obj6, 0);
    init_track_obj(&obj7, 0);

    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    rot = NULL;
    mk = NULL;
    CHECK(pGetRunningObjectTable(0u, &rot) == G_S_OK && rot != NULL);
    CHECK(pCreateItemMoniker(L"!", L"com150_probe_5", &mk) == G_S_OK && mk != NULL);
    cookie = 0;
    CHECK(call_rot_register(rot, G_ROTFLAGS_REGISTRATIONKEEPSALIVE, &obj5, mk, &cookie) == G_S_OK);
    CHECK(cookie != 0 && obj5.refs == 2);
    call_com_release(mk);
    call_com_release(rot);
    pCoUninitialize();
    CHECK(obj5.refs == 1);

    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    rot = NULL;
    mk = NULL;
    CHECK(pGetRunningObjectTable(0u, &rot) == G_S_OK && rot != NULL);
    CHECK(pCreateItemMoniker(L"!", L"com150_probe_6", &mk) == G_S_OK && mk != NULL);
    cookie = 0;
    CHECK(call_rot_register(rot, G_ROTFLAGS_REGISTRATIONKEEPSALIVE, &obj6, mk, &cookie) == G_S_OK);
    CHECK(cookie != 0 && obj6.refs == 2);
    call_com_release(mk);
    call_com_release(rot);
    pDestroyRunningObjectTable();
    CHECK(obj6.refs == 1);
    pCoUninitialize();

    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    rot = NULL;
    mk = NULL;
    CHECK(pGetRunningObjectTable(0u, &rot) == G_S_OK && rot != NULL);
    CHECK(pCreateItemMoniker(L"!", L"com150_probe_7", &mk) == G_S_OK && mk != NULL);
    cookie = 0;
    CHECK(call_rot_register(rot, G_ROTFLAGS_REGISTRATIONKEEPSALIVE, &obj7, mk, &cookie) == G_S_OK);
    CHECK(cookie != 0 && obj7.refs == 2);
    call_com_release(mk);
    call_com_release(rot);
    pCoUninitialize();
    CHECK(obj7.refs == 1);

    /* 7. Concurrent multi-thread SetCleanupFlag/ClearCleanupFlag stress. */
    StressArgs s1 = { 0x100u };
    StressArgs s2 = { 0x200u };
    HANDLE t1 = CreateThread(NULL, 0, cleanup_flag_stress_proc, &s1, 0, NULL);
    HANDLE t2 = CreateThread(NULL, 0, cleanup_flag_stress_proc, &s2, 0, NULL);
    CHECK(t1 != NULL && t2 != NULL);
    CHECK(WaitForSingleObject(t1, INFINITE) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(t2, INFINITE) == WAIT_OBJECT_0);
    CHECK(CloseHandle(t1) == TRUE && CloseHandle(t2) == TRUE);

    CHECK(FreeLibrary(ole32) == TRUE);
    CHECK(FreeLibrary(combase) == TRUE);
    puts("PASS zero_com150");
    return 0;
}
