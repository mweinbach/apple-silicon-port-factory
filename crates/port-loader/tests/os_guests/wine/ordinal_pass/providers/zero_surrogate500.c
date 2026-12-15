// Dynamic Win64 guest regression for combase.dll!InternalCoRegisterSurrogatedObject.
//
// Retail AMD64 PE + PDB evidence (Windows 11 22H2 combase.dll 10.0.22621.317,
// RVA 0x1b1db0; corroborated in 26100.863 RVA 0x178d80 and 10240 RVA 0x152d90):
// - Signature: HRESULT WINAPI InternalCoRegisterSurrogatedObject(IUnknown *pUnk)
// - Calls pUnk->QueryInterface(&IID_IOleInPlaceActiveObject, &pInplaceObject),
//   where IID_IOleInPlaceActiveObject = {00000117-0000-0000-C000-000000000046}
//   (22621.317 RVA 0x2c2f68).
// - On exact S_OK (0): allocates a 24-byte CSurrogatedObjectList node
//   { _pInplaceObject (+0x00), _hWnd (+0x08) = NULL, _pNext (+0x10) = prev }
//   and pushes it onto TEB->ReservedForOle (+0x1758) -> pSurrogateList (+0x148),
//   retaining the QI'd IOleInPlaceActiveObject reference.
// - On E_NOINTERFACE (0x80004002): maps return code to S_OK without allocating
//   or modifying pSurrogateList.
// - On any other non-zero HRESULT (e.g. E_FAIL, S_FALSE): propagates the
//   HRESULT verbatim without allocating or modifying pSurrogateList.
// - Balanced CoUninitialize releases retained IOleInPlaceActiveObject references
//   and clears OleTLS+0x148 when the STA apartment uninitializes.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define G_S_OK                       ((HRESULT)0x00000000L)
#define G_S_FALSE                    ((HRESULT)0x00000001L)
#define G_E_NOTIMPL                  ((HRESULT)0x80004001L)
#define G_E_NOINTERFACE              ((HRESULT)0x80004002L)
#define G_E_POINTER                  ((HRESULT)0x80004003L)
#define G_E_FAIL                     ((HRESULT)0x80004005L)
#define G_E_UNEXPECTED               ((HRESULT)0x8000FFFFL)
#define G_CO_E_NOTINITIALIZED        ((HRESULT)0x800401F0L)

#define G_COINIT_MULTITHREADED       0x0u
#define G_COINIT_APARTMENTTHREADED   0x2u

#define G_TEB_OFF_RESERVED_FOR_OLE   0x1758u
#define G_OLETLS_OFF_SURROGATE_LIST  0x148u

typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *, DWORD);
typedef void    (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_InternalTlsAllocData)(BYTE **);
typedef void    (WINAPI *fn_CleanupTlsOleState)(BYTE *);
typedef HRESULT (WINAPI *fn_InternalCoRegisterSurrogatedObject)(void *);
typedef HRESULT (WINAPI *fn_InternalDoATClassCreate)(const void *, const GUID *, const GUID *, void **);

static const GUID G_IID_IUNKNOWN = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID G_IID_IOLEINPLACEACTIVEOBJECT = {
    0x00000117u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};

typedef struct SurrogatedObjectNode {
    void *pInplaceObject;
    HWND  hWnd;
    struct SurrogatedObjectNode *pNext;
} SurrogatedObjectNode;

_Static_assert(sizeof(SurrogatedObjectNode) == 24, "CSurrogatedObjectList size");
_Static_assert(offsetof(SurrogatedObjectNode, pInplaceObject) == 0x00, "_pInplaceObject offset");
_Static_assert(offsetof(SurrogatedObjectNode, hWnd) == 0x08, "_hWnd offset");
_Static_assert(offsetof(SurrogatedObjectNode, pNext) == 0x10, "_pNext offset");

typedef struct OipaoVtbl {
    HRESULT (WINAPI *QueryInterface)(void *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *self);
    ULONG   (WINAPI *Release)(void *self);
    HRESULT (WINAPI *GetWindow)(void *self, HWND *phwnd);
    HRESULT (WINAPI *ContextSensitiveHelp)(void *self, BOOL fEnterMode);
    HRESULT (WINAPI *TranslateAccelerator)(void *self, LPMSG lpmsg);
    HRESULT (WINAPI *OnFrameWindowActivate)(void *self, BOOL fActivate);
    HRESULT (WINAPI *OnDocWindowActivate)(void *self, BOOL fActivate);
    HRESULT (WINAPI *ResizeBorder)(void *self, const RECT *prcBorder, void *pUIWindow, BOOL fFrameWindow);
    HRESULT (WINAPI *EnableModeless)(void *self, BOOL fEnable);
} OipaoVtbl;

typedef struct TestSurrogateObj {
    const OipaoVtbl *unk_vtbl;
    const OipaoVtbl *oipao_vtbl;
    const OipaoVtbl *bad_oipao_vtbl;
    ULONG            refs;
    ULONG            qi_calls;
    ULONG            addref_calls;
    ULONG            release_calls;
    HRESULT          qi_hr;
    int              return_mode; // 0 = distinct &oipao_vtbl, 1 = primary &unk_vtbl, 2 = &bad_oipao_vtbl
    int              iid_matched;
    int              track_release_seq;
    GUID             last_iid;
    void            *last_release_this;
    void            *tls_head_at_release;
    int              saw_tls_at_release;
    ULONG            release_seqs[4];
    fn_InternalCoRegisterSurrogatedObject reenter_fn;
    void            *reenter_arg;
    HRESULT          reenter_hr;
    fn_CoUninitialize uninit_in_qi;
} TestSurrogateObj;

static ULONG g_release_seq = 0;
static TestSurrogateObj hosted;
static fn_InternalCoRegisterSurrogatedObject register_hosted;
static HWND host_window;
static HANDLE translated;
static DWORD host_tid;
static LONG window_queries, translated_keys;

static BYTE *read_teb_ole_tls(void) {
    BYTE *tls = NULL;
    memcpy(&tls, (const BYTE *)NtCurrentTeb() + G_TEB_OFF_RESERVED_FOR_OLE, sizeof(tls));
    return tls;
}

static BYTE *get_ole_tls(fn_InternalTlsAllocData pAlloc) {
    BYTE *tls = read_teb_ole_tls();
    if (tls != NULL) {
        return tls;
    }
    if (pAlloc != NULL) {
        if (pAlloc(&tls) == G_S_OK && tls != NULL) {
            return tls;
        }
    }
    return NULL;
}

static SurrogatedObjectNode *read_surrogate_head(const BYTE *tls) {
    SurrogatedObjectNode *head = NULL;
    if (tls == NULL) {
        return NULL;
    }
    memcpy(&head, tls + G_OLETLS_OFF_SURROGATE_LIST, sizeof(head));
    return head;
}

static int read_node(const SurrogatedObjectNode *ptr, SurrogatedObjectNode *out) {
    if (ptr == NULL || out == NULL) {
        return 0;
    }
    memcpy(out, ptr, sizeof(*out));
    return 1;
}

static TestSurrogateObj *obj_from_oipao(void *iface) {
    return (TestSurrogateObj *)((BYTE *)iface - offsetof(TestSurrogateObj, oipao_vtbl));
}

static TestSurrogateObj *obj_from_bad_oipao(void *iface) {
    return (TestSurrogateObj *)((BYTE *)iface - offsetof(TestSurrogateObj, bad_oipao_vtbl));
}

static HRESULT WINAPI common_qi(TestSurrogateObj *obj, const GUID *riid, void **ppv) {
    if (ppv != NULL) {
        *ppv = NULL;
    }
    obj->qi_calls++;
    if (riid == NULL || ppv == NULL) {
        return G_E_POINTER;
    }
    memcpy(&obj->last_iid, riid, sizeof(GUID));

    if (obj->reenter_fn != NULL) {
        obj->reenter_hr = obj->reenter_fn(obj->reenter_arg);
    }
    if (obj->uninit_in_qi != NULL) {
        obj->uninit_in_qi();
    }

    if (memcmp(riid, &G_IID_IUNKNOWN, sizeof(GUID)) == 0) {
        *ppv = &obj->unk_vtbl;
        obj->refs++;
        obj->addref_calls++;
        return G_S_OK;
    }
    if (memcmp(riid, &G_IID_IOLEINPLACEACTIVEOBJECT, sizeof(GUID)) == 0) {
        obj->iid_matched = 1;
        if (obj->qi_hr != G_S_OK) {
            return obj->qi_hr;
        }
        if (obj->return_mode == 1) {
            *ppv = &obj->unk_vtbl;
        } else if (obj->return_mode == 2) {
            *ppv = &obj->bad_oipao_vtbl;
        } else {
            *ppv = &obj->oipao_vtbl;
        }
        obj->refs++;
        obj->addref_calls++;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI common_addref(TestSurrogateObj *obj) {
    obj->addref_calls++;
    return ++obj->refs;
}

static ULONG WINAPI common_release(TestSurrogateObj *obj, void *iface) {
    ULONG idx = obj->release_calls;
    obj->release_calls++;
    obj->last_release_this = iface;
    if (obj->track_release_seq && idx < 4u) {
        obj->release_seqs[idx] = ++g_release_seq;
    }
    BYTE *tls = read_teb_ole_tls();
    if (tls != NULL) {
        obj->saw_tls_at_release = 1;
        obj->tls_head_at_release = read_surrogate_head(tls);
    }
    if (obj->refs > 0u) {
        obj->refs--;
    }
    return obj->refs;
}

static HRESULT WINAPI unk_qi(void *self, const GUID *riid, void **ppv) {
    return common_qi((TestSurrogateObj *)self, riid, ppv);
}

static ULONG WINAPI unk_addref(void *self) {
    return common_addref((TestSurrogateObj *)self);
}

static ULONG WINAPI unk_release(void *self) {
    return common_release((TestSurrogateObj *)self, self);
}

static HRESULT WINAPI oipao_qi(void *self, const GUID *riid, void **ppv) {
    return common_qi(obj_from_oipao(self), riid, ppv);
}

static ULONG WINAPI oipao_addref(void *self) {
    return common_addref(obj_from_oipao(self));
}

static ULONG WINAPI oipao_release(void *self) {
    return common_release(obj_from_oipao(self), self);
}

static HRESULT WINAPI bad_oipao_qi(void *self, const GUID *riid, void **ppv) {
    return common_qi(obj_from_bad_oipao(self), riid, ppv);
}

static ULONG WINAPI bad_oipao_addref(void *self) {
    return common_addref(obj_from_bad_oipao(self));
}

static ULONG WINAPI bad_oipao_release(void *self) {
    return common_release(obj_from_bad_oipao(self), self);
}

static HRESULT WINAPI stub_get_window(void *self, HWND *phwnd) {
    if (phwnd == NULL) {
        return G_E_POINTER;
    }
    if (self == &hosted.oipao_vtbl && GetCurrentThreadId() == host_tid) {
        window_queries++;
        *phwnd = host_window;
        return G_S_OK;
    }
    *phwnd = NULL;
    return G_E_FAIL;
}

static HRESULT WINAPI stub_context_help(void *self, BOOL fEnterMode) {
    (void)self;
    (void)fEnterMode;
    return G_S_OK;
}

static HRESULT WINAPI stub_translate_accel(void *self, LPMSG lpmsg) {
    if (self == &hosted.oipao_vtbl && host_tid == GetCurrentThreadId() &&
        lpmsg->hwnd == host_window && lpmsg->message == WM_KEYDOWN &&
        lpmsg->wParam == (WPARAM)('A' + translated_keys)) {
        if (++translated_keys == 2 && DestroyWindow(host_window)) SetEvent(translated);
        return G_S_OK;
    }
    return G_S_FALSE;
}

static HRESULT WINAPI stub_on_frame_activate(void *self, BOOL fActivate) {
    (void)self;
    (void)fActivate;
    return G_S_OK;
}

static HRESULT WINAPI stub_on_doc_activate(void *self, BOOL fActivate) {
    (void)self;
    (void)fActivate;
    return G_S_OK;
}

static HRESULT WINAPI stub_resize_border(
    void *self,
    const RECT *prcBorder,
    void *pUIWindow,
    BOOL fFrameWindow
) {
    (void)self;
    (void)prcBorder;
    (void)pUIWindow;
    (void)fFrameWindow;
    return G_S_OK;
}

static HRESULT WINAPI stub_enable_modeless(void *self, BOOL fEnable) {
    (void)self;
    (void)fEnable;
    return G_S_OK;
}

static const OipaoVtbl g_unk_vtbl = {
    unk_qi,
    unk_addref,
    unk_release,
    stub_get_window,
    stub_context_help,
    stub_translate_accel,
    stub_on_frame_activate,
    stub_on_doc_activate,
    stub_resize_border,
    stub_enable_modeless,
};

static const OipaoVtbl g_oipao_vtbl = {
    oipao_qi,
    oipao_addref,
    oipao_release,
    stub_get_window,
    stub_context_help,
    stub_translate_accel,
    stub_on_frame_activate,
    stub_on_doc_activate,
    stub_resize_border,
    stub_enable_modeless,
};

// Valid Release (slot 2), NULL GetWindow (slot 3) to verify rollback Release.
static const OipaoVtbl g_bad_oipao_vtbl = {
    bad_oipao_qi,
    bad_oipao_addref,
    bad_oipao_release,
    NULL,
    stub_context_help,
    stub_translate_accel,
    stub_on_frame_activate,
    stub_on_doc_activate,
    stub_resize_border,
    stub_enable_modeless,
};

static void init_obj(TestSurrogateObj *obj, HRESULT qi_hr, int return_mode) {
    memset(obj, 0, sizeof(*obj));
    obj->unk_vtbl = &g_unk_vtbl;
    obj->oipao_vtbl = &g_oipao_vtbl;
    obj->bad_oipao_vtbl = &g_bad_oipao_vtbl;
    obj->refs = 1u;
    obj->qi_hr = qi_hr;
    obj->return_mode = return_mode;
}

static HRESULT WINAPI get_hosted(const GUID *clsid, const GUID *iid, void **out) {
    (void)clsid;
    *out = NULL;
    host_tid = GetCurrentThreadId();
    host_window = CreateWindowExW(0, L"Static", NULL, 0, 0, 0, 8, 8, HWND_MESSAGE, NULL, NULL, NULL);
    if (!host_window || register_hosted(&hosted) != G_S_OK ||
        !PostMessageW(host_window, WM_KEYDOWN, 'A', 1) ||
        !PostMessageW(host_window, WM_KEYDOWN, 'B', 1)) return G_E_FAIL;
    return common_qi(&hosted, iid, out);
}

typedef struct WorkerCtx {
    fn_CoInitializeEx                     pInit;
    fn_CoUninitialize                     pUninit;
    fn_InternalTlsAllocData               pTlsAlloc;
    fn_CleanupTlsOleState                 pTlsCleanup;
    fn_InternalCoRegisterSurrogatedObject pReg;
    BYTE                                 *main_tls;
} WorkerCtx;

static DWORD WINAPI worker_thread_proc(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    TestSurrogateObj w1, w2, w_noiface;
    init_obj(&w1, G_S_OK, 0);
    init_obj(&w2, G_S_OK, 1);
    init_obj(&w_noiface, G_E_NOINTERFACE, 0);

    // QI precedes TLS access. Unsupported apartments must balance its reference.
    CHECK(ctx->pReg(&w1) == G_CO_E_NOTINITIALIZED);
    CHECK(w1.qi_calls == 1u && w1.release_calls == 1u && w1.refs == 1u);
    init_obj(&w1, G_S_OK, 0);

    // Initialize STA without pre-calling InternalTlsAllocData.
    CHECK(ctx->pInit(NULL, G_COINIT_APARTMENTTHREADED) == G_S_OK);
    CHECK(ctx->pReg(&w_noiface) == G_S_OK);
    CHECK(w_noiface.qi_calls == 1u && w_noiface.iid_matched == 1 && w_noiface.refs == 1u);

    // First positive registration materializes OleTLS on TEB+0x1758.
    CHECK(ctx->pReg(&w1) == G_S_OK);
    CHECK(w1.qi_calls == 1u && w1.iid_matched == 1 && w1.addref_calls == 1u && w1.refs == 2u);

    BYTE *wtls = get_ole_tls(ctx->pTlsAlloc);
    CHECK(wtls != NULL && wtls != ctx->main_tls);
    CHECK(read_teb_ole_tls() == wtls);

    SurrogatedObjectNode *wn1 = read_surrogate_head(wtls);
    SurrogatedObjectNode snap;
    CHECK(read_node(wn1, &snap));
    CHECK(snap.pInplaceObject == (void *)&w1.oipao_vtbl);
    CHECK(snap.hWnd == NULL);
    CHECK(snap.pNext == NULL);

    // Second registration pushes in LIFO order.
    CHECK(ctx->pReg(&w2) == G_S_OK);
    CHECK(w2.qi_calls == 1u && w2.iid_matched == 1 && w2.refs == 2u);

    SurrogatedObjectNode *wn2 = read_surrogate_head(wtls);
    CHECK(wn2 != NULL && wn2 != wn1);
    CHECK(read_node(wn2, &snap));
    CHECK(snap.pInplaceObject == (void *)&w2.unk_vtbl);
    CHECK(snap.hWnd == NULL);
    CHECK(snap.pNext == wn1);

    // Balanced CoUninitialize releases both retained references and clears OleTLS+0x148.
    ctx->pUninit();
    CHECK(w1.refs == 1u && w1.release_calls == 1u && w1.last_release_this == (void *)&w1.oipao_vtbl);
    CHECK(w2.refs == 1u && w2.release_calls == 1u && w2.last_release_this == (void *)&w2.unk_vtbl);
    CHECK(w1.saw_tls_at_release && w1.tls_head_at_release == NULL);
    CHECK(w2.saw_tls_at_release && w2.tls_head_at_release == NULL);
    BYTE *wtls_after = read_teb_ole_tls();
    if (wtls_after != NULL) {
        CHECK(read_surrogate_head(wtls_after) == NULL);
        ctx->pTlsCleanup(wtls_after);
    }
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE combase = LoadLibraryW(L"combase.dll");
    CHECK(combase != NULL);

    GET(combase, fn_CoInitializeEx, CoInitializeEx);
    GET(combase, fn_CoUninitialize, CoUninitialize);
    GET(combase, fn_InternalTlsAllocData, InternalTlsAllocData);
    GET(combase, fn_CleanupTlsOleState, CleanupTlsOleState);
    GET(combase, fn_InternalCoRegisterSurrogatedObject, InternalCoRegisterSurrogatedObject);

    // 1. Uninitialized thread and MTA thread reject with CO_E_NOTINITIALIZED.
    TestSurrogateObj pre_obj;
    init_obj(&pre_obj, G_S_OK, 0);
    CHECK(pInternalCoRegisterSurrogatedObject(&pre_obj) == G_CO_E_NOTINITIALIZED);
    CHECK(pre_obj.qi_calls == 1u && pre_obj.release_calls == 1u && pre_obj.refs == 1u);

    CHECK(pCoInitializeEx(NULL, G_COINIT_MULTITHREADED) == G_S_OK);
    CHECK(pInternalCoRegisterSurrogatedObject(&pre_obj) == G_CO_E_NOTINITIALIZED);
    CHECK(pre_obj.qi_calls == 2u && pre_obj.release_calls == 2u && pre_obj.refs == 1u);
    pCoUninitialize();

    // 2. Classic STA setup (nested init count = 2), NULL rejection, initial OleTLS+0x148 == NULL.
    CHECK(pCoInitializeEx(NULL, G_COINIT_APARTMENTTHREADED) == G_S_OK);
    CHECK(pCoInitializeEx(NULL, G_COINIT_APARTMENTTHREADED) == G_S_FALSE);
    CHECK(pInternalCoRegisterSurrogatedObject(NULL) == G_E_POINTER);

    BYTE *tls = get_ole_tls(pInternalTlsAllocData);
    CHECK(tls != NULL);
    CHECK(read_teb_ole_tls() == tls);
    CHECK(read_surrogate_head(tls) == NULL);

    // 3. E_NOINTERFACE maps to S_OK; E_FAIL and S_FALSE propagate verbatim; none push a node.
    TestSurrogateObj obj_noiface, obj_fail, obj_sfalse;
    init_obj(&obj_noiface, G_E_NOINTERFACE, 0);
    init_obj(&obj_fail, G_E_FAIL, 0);
    init_obj(&obj_sfalse, G_S_FALSE, 0);

    CHECK(pInternalCoRegisterSurrogatedObject(&obj_noiface) == G_S_OK);
    CHECK(obj_noiface.qi_calls == 1u && obj_noiface.iid_matched == 1);
    CHECK(obj_noiface.addref_calls == 0u && obj_noiface.release_calls == 0u && obj_noiface.refs == 1u);
    CHECK(read_surrogate_head(tls) == NULL);

    CHECK(pInternalCoRegisterSurrogatedObject(&obj_fail) == G_E_FAIL);
    CHECK(obj_fail.qi_calls == 1u && obj_fail.iid_matched == 1);
    CHECK(obj_fail.addref_calls == 0u && obj_fail.release_calls == 0u && obj_fail.refs == 1u);
    CHECK(read_surrogate_head(tls) == NULL);

    CHECK(pInternalCoRegisterSurrogatedObject(&obj_sfalse) == G_S_FALSE);
    CHECK(obj_sfalse.qi_calls == 1u && obj_sfalse.iid_matched == 1);
    CHECK(obj_sfalse.addref_calls == 0u && obj_sfalse.release_calls == 0u && obj_sfalse.refs == 1u);
    CHECK(read_surrogate_head(tls) == NULL);

    // 4. Positive live local IOleInPlaceActiveObject QI, distinct sub-interface identity,
    //    refs, and nested LIFO 24-byte list nodes at OleTLS+0x148.
    TestSurrogateObj obj1, obj2;
    init_obj(&obj1, G_S_OK, 0); // returns distinct &obj1.oipao_vtbl
    init_obj(&obj2, G_S_OK, 1); // returns primary &obj2.unk_vtbl
    obj1.track_release_seq = 1;
    obj2.track_release_seq = 1;

    CHECK(pInternalCoRegisterSurrogatedObject(&obj1) == G_S_OK);
    CHECK(obj1.qi_calls == 1u && obj1.iid_matched == 1);
    CHECK(obj1.addref_calls == 1u && obj1.release_calls == 0u && obj1.refs == 2u);

    BYTE *tls_check = NULL;
    CHECK(pInternalTlsAllocData(&tls_check) == G_S_OK && tls_check == tls);

    SurrogatedObjectNode *node1 = read_surrogate_head(tls);
    SurrogatedObjectNode snap;
    CHECK(read_node(node1, &snap));
    CHECK(snap.pInplaceObject == (void *)&obj1.oipao_vtbl);
    CHECK(snap.pInplaceObject != (void *)&obj1.unk_vtbl);
    CHECK(snap.hWnd == NULL);
    CHECK(snap.pNext == NULL);

    CHECK(pInternalCoRegisterSurrogatedObject(&obj2) == G_S_OK);
    CHECK(obj2.qi_calls == 1u && obj2.iid_matched == 1);
    CHECK(obj2.addref_calls == 1u && obj2.release_calls == 0u && obj2.refs == 2u);

    SurrogatedObjectNode *node2 = read_surrogate_head(tls);
    CHECK(node2 != NULL && node2 != node1);
    CHECK(read_node(node2, &snap));
    CHECK(snap.pInplaceObject == (void *)&obj2.unk_vtbl);
    CHECK(snap.hWnd == NULL);
    CHECK(snap.pNext == node1);
    CHECK(read_node(node1, &snap));
    CHECK(snap.pInplaceObject == (void *)&obj1.oipao_vtbl && snap.hWnd == NULL && snap.pNext == NULL);

    // Interleaved E_NOINTERFACE and E_FAIL leave existing list head intact.
    CHECK(pInternalCoRegisterSurrogatedObject(&obj_noiface) == G_S_OK);
    CHECK(pInternalCoRegisterSurrogatedObject(&obj_fail) == G_E_FAIL);
    CHECK(obj_noiface.qi_calls == 2u && obj_fail.qi_calls == 2u);
    CHECK(read_surrogate_head(tls) == node2);

    // Duplicate/nested registration of obj1 pushes a third distinct 24-byte node.
    CHECK(pInternalCoRegisterSurrogatedObject(&obj1) == G_S_OK);
    CHECK(obj1.qi_calls == 2u && obj1.addref_calls == 2u && obj1.release_calls == 0u && obj1.refs == 3u);

    SurrogatedObjectNode *node3 = read_surrogate_head(tls);
    CHECK(node3 != NULL && node3 != node2 && node3 != node1);
    CHECK(read_node(node3, &snap));
    CHECK(snap.pInplaceObject == (void *)&obj1.oipao_vtbl);
    CHECK(snap.hWnd == NULL);
    CHECK(snap.pNext == node2);
    CHECK(read_node(node2, &snap) && snap.pNext == node1);
    CHECK(read_node(node1, &snap) && snap.pNext == NULL);

    // 5. Re-entrant registration inside QI is rejected (E_UNEXPECTED); NULL slot 3 on
    //    returned IOleInPlaceActiveObject vtable rolls back with Release (E_NOTIMPL).
    TestSurrogateObj obj_reenter, obj_reenter_inner, obj_bad_vtbl;
    init_obj(&obj_reenter_inner, G_S_OK, 0);
    init_obj(&obj_reenter, G_E_NOINTERFACE, 0);
    obj_reenter.reenter_fn = pInternalCoRegisterSurrogatedObject;
    obj_reenter.reenter_arg = &obj_reenter_inner;
    obj_reenter.reenter_hr = G_S_OK;

    CHECK(pInternalCoRegisterSurrogatedObject(&obj_reenter) == G_S_OK);
    CHECK(obj_reenter.qi_calls == 1u && obj_reenter.reenter_hr == G_E_UNEXPECTED);
    CHECK(obj_reenter_inner.qi_calls == 0u && obj_reenter_inner.refs == 1u);
    CHECK(read_surrogate_head(tls) == node3);

    init_obj(&obj_bad_vtbl, G_S_OK, 2);
    CHECK(pInternalCoRegisterSurrogatedObject(&obj_bad_vtbl) == G_E_NOTIMPL);
    CHECK(obj_bad_vtbl.qi_calls == 1u && obj_bad_vtbl.addref_calls == 1u);
    CHECK(obj_bad_vtbl.release_calls == 1u && obj_bad_vtbl.refs == 1u);
    CHECK(obj_bad_vtbl.last_release_this == (void *)&obj_bad_vtbl.bad_oipao_vtbl);
    CHECK(read_surrogate_head(tls) == node3);

    // 6. Balanced CoUninitialize: nested first CoUninitialize (count 2 -> 1) keeps nodes
    //    and retained refs alive; final CoUninitialize (count 1 -> 0) clears OleTLS+0x148
    //    and Releases all retained IOleInPlaceActiveObject references in LIFO order.
    pCoUninitialize();
    CHECK(obj1.refs == 3u && obj1.release_calls == 0u);
    CHECK(obj2.refs == 2u && obj2.release_calls == 0u);
    CHECK(read_surrogate_head(tls) == node3);

    g_release_seq = 0u;
    pCoUninitialize();
    CHECK(obj1.release_calls == 2u && obj1.refs == 1u);
    CHECK(obj1.last_release_this == (void *)&obj1.oipao_vtbl);
    CHECK(obj2.release_calls == 1u && obj2.refs == 1u);
    CHECK(obj2.last_release_this == (void *)&obj2.unk_vtbl);
    // LIFO stack top-to-bottom was [node3(obj1), node2(obj2), node1(obj1)].
    CHECK(obj1.release_seqs[0] == 1u && obj2.release_seqs[0] == 2u && obj1.release_seqs[1] == 3u);
    CHECK(obj1.saw_tls_at_release && obj1.tls_head_at_release == NULL);
    CHECK(obj2.saw_tls_at_release && obj2.tls_head_at_release == NULL);
    BYTE *tls_post = read_teb_ole_tls();
    if (tls_post != NULL) {
        CHECK(read_surrogate_head(tls_post) == NULL);
    }

    // 7. CoUninitialize during QI rolls back the returned reference and returns CO_E_NOTINITIALIZED.
    CHECK(pCoInitializeEx(NULL, G_COINIT_APARTMENTTHREADED) == G_S_OK);
    TestSurrogateObj obj_uninit_qi;
    init_obj(&obj_uninit_qi, G_S_OK, 0);
    obj_uninit_qi.uninit_in_qi = pCoUninitialize;
    CHECK(pInternalCoRegisterSurrogatedObject(&obj_uninit_qi) == G_CO_E_NOTINITIALIZED);
    CHECK(obj_uninit_qi.qi_calls == 1u && obj_uninit_qi.addref_calls == 1u);
    CHECK(obj_uninit_qi.release_calls == 1u && obj_uninit_qi.refs == 1u);
    CHECK(obj_uninit_qi.last_release_this == (void *)&obj_uninit_qi.oipao_vtbl);
    tls_post = read_teb_ole_tls();
    if (tls_post != NULL) {
        CHECK(read_surrogate_head(tls_post) == NULL);
    }

    // 8. Per-thread isolation: worker thread initializes its own STA + OleTLS+0x148 list
    //    without disturbing the main thread's live registration or refcount.
    CHECK(pCoInitializeEx(NULL, G_COINIT_APARTMENTTHREADED) == G_S_OK);
    TestSurrogateObj main_obj;
    init_obj(&main_obj, G_S_OK, 0);
    CHECK(pInternalCoRegisterSurrogatedObject(&main_obj) == G_S_OK);
    CHECK(main_obj.refs == 2u);

    BYTE *main_tls = get_ole_tls(pInternalTlsAllocData);
    CHECK(main_tls != NULL);
    SurrogatedObjectNode *main_node = read_surrogate_head(main_tls);
    CHECK(read_node(main_node, &snap));
    CHECK(snap.pInplaceObject == (void *)&main_obj.oipao_vtbl && snap.hWnd == NULL && snap.pNext == NULL);

    WorkerCtx wctx;
    wctx.pInit = pCoInitializeEx;
    wctx.pUninit = pCoUninitialize;
    wctx.pTlsAlloc = pInternalTlsAllocData;
    wctx.pTlsCleanup = pCleanupTlsOleState;
    wctx.pReg = pInternalCoRegisterSurrogatedObject;
    wctx.main_tls = main_tls;

    HANDLE th = CreateThread(NULL, 0, worker_thread_proc, &wctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
    DWORD exit_code = 99u;
    CHECK(GetExitCodeThread(th, &exit_code) && exit_code == 0u);
    CHECK(CloseHandle(th));

    // Main thread state is untouched until its own balanced CoUninitialize.
    CHECK(main_obj.refs == 2u && main_obj.release_calls == 0u);
    CHECK(read_surrogate_head(main_tls) == main_node);
    CHECK(read_node(main_node, &snap));
    CHECK(snap.pInplaceObject == (void *)&main_obj.oipao_vtbl && snap.hWnd == NULL && snap.pNext == NULL);

    pCoUninitialize();
    CHECK(main_obj.refs == 1u && main_obj.release_calls == 1u);
    CHECK(main_obj.last_release_this == (void *)&main_obj.oipao_vtbl);
    tls_post = read_teb_ole_tls();
    if (tls_post != NULL) {
        CHECK(read_surrogate_head(tls_post) == NULL);
        pCleanupTlsOleState(tls_post);
    }

    // Run the consumer through the dedicated STA's actual message loop.
    GET(combase, fn_InternalDoATClassCreate, InternalDoATClassCreate);
    CHECK(pCoInitializeEx(NULL, G_COINIT_MULTITHREADED) == G_S_OK);
    translated = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(translated);
    init_obj(&hosted, G_S_OK, 0);
    register_hosted = pInternalCoRegisterSurrogatedObject;
    void *proxy = NULL;
    CHECK(pInternalDoATClassCreate((const void *)get_hosted, &G_IID_IOLEINPLACEACTIVEOBJECT,
                                   &G_IID_IUNKNOWN, &proxy) == G_S_OK);
    CHECK(proxy && host_tid != GetCurrentThreadId());
    CHECK(WaitForSingleObject(translated, 5000) == WAIT_OBJECT_0);
    CHECK(translated_keys == 2 && window_queries == 1);
    CHECK((*(const OipaoVtbl **)proxy)->Release(proxy) == 0);
    pCoUninitialize();
    CHECK(hosted.refs == 1 && CloseHandle(translated));
    CHECK(FreeLibrary(combase));
    puts("PASS zero_surrogate500");
    return 0;
}
