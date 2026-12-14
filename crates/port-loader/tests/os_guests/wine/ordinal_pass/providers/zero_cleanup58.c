// Dynamic Win64 guest test for verified guest-local combase.dll disconnect
// notification callback exports:
//   InternalCoRegisterDisconnectCallback   (#483, RVA 0x17b940 -> 0x16c424)
//   InternalCoUnregisterDisconnectCallback (#486, RVA 0x172eb0)
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#ifndef CO_E_NOTINITIALIZED
#define CO_E_NOTINITIALIZED ((HRESULT)0x800401F0L)
#endif
#ifndef CO_E_NOT_SUPPORTED
#define CO_E_NOT_SUPPORTED ((HRESULT)0x80004021L)
#endif
#ifndef E_UNEXPECTED
#define E_UNEXPECTED ((HRESULT)0x8000FFFFL)
#endif
#ifndef MSHLFLAGS_NORMAL
#define MSHLFLAGS_NORMAL 0UL
#endif
#ifndef MSHLFLAGS_NOPING
#define MSHLFLAGS_NOPING 4UL
#endif
#ifndef COINIT_MULTITHREADED
#define COINIT_MULTITHREADED 0x0UL
#endif
#ifndef COINIT_APARTMENTTHREADED
#define COINIT_APARTMENTTHREADED 0x2UL
#endif

_Static_assert(sizeof(void *) == 8, "Win64 pointer size");
_Static_assert(sizeof(DWORD) == 4, "Win64 DWORD size");
_Static_assert(sizeof(HRESULT) == 4, "Win64 HRESULT size");
_Static_assert(sizeof(GUID) == 16, "Win64 GUID size");

typedef HRESULT (WINAPI *reg_disc_cb_fn)(void *, DWORD, void *, void *, void **);
typedef HRESULT (WINAPI *unreg_disc_cb_fn)(void *);
typedef HRESULT (WINAPI *co_init_ex_fn)(LPVOID, DWORD);
typedef void (WINAPI *co_uninit_fn)(void);
typedef HRESULT (WINAPI *co_disconnect_fn)(void *, DWORD);
typedef HRESULT (WINAPI *co_inc_mta_fn)(void **);
typedef HRESULT (WINAPI *co_dec_mta_fn)(void *);

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name)

static const GUID G_IID_IUNKNOWN = {
    0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_INOMARSHAL = {
    0xecc8691b, 0xc1db, 0x4dc0, { 0x85, 0x5e, 0x65, 0xf6, 0xc5, 0x51, 0xaf, 0x49 }
};
static const GUID G_IID_IAGILEOBJECT = {
    0x94ea2b94, 0xe9cc, 0x49e0, { 0xc0, 0xff, 0xee, 0x64, 0xca, 0x8f, 0x5b, 0x90 }
};

static reg_disc_cb_fn g_reg = NULL;
static unreg_disc_cb_fn g_unreg = NULL;
static co_disconnect_fn g_disconnect = NULL;

/* --- Simple COM object with optional INoMarshal / IAgileObject --- */
typedef struct SimpleObj SimpleObj;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(SimpleObj *, const GUID *, void **);
    ULONG (WINAPI *AddRef)(SimpleObj *);
    ULONG (WINAPI *Release)(SimpleObj *);
} SimpleObjVtbl;

struct SimpleObj {
    const SimpleObjVtbl *lpVtbl;
    ULONG refs;
    int no_marshal;
    int agile;
};

static HRESULT WINAPI simple_qi(SimpleObj *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    if (memcmp(riid, &G_IID_IUNKNOWN, sizeof(GUID)) == 0 ||
        (self->no_marshal && memcmp(riid, &G_IID_INOMARSHAL, sizeof(GUID)) == 0) ||
        (self->agile && memcmp(riid, &G_IID_IAGILEOBJECT, sizeof(GUID)) == 0)) {
        self->refs++;
        memcpy(ppv, &self, sizeof(self));
        return S_OK;
    }
    void *z = NULL;
    memcpy(ppv, &z, sizeof(z));
    return E_NOINTERFACE;
}

static ULONG WINAPI simple_addref(SimpleObj *self) {
    return ++self->refs;
}

static ULONG WINAPI simple_release(SimpleObj *self) {
    return --self->refs;
}

static const SimpleObjVtbl g_simple_vtbl = {
    simple_qi, simple_addref, simple_release
};

/* --- Dual-interface COM object sharing one canonical IUnknown --- */
typedef struct DualObj DualObj;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG (WINAPI *AddRef)(void *);
    ULONG (WINAPI *Release)(void *);
} DualIfaceVtbl;

struct DualObj {
    const DualIfaceVtbl *primary_vtbl;
    const DualIfaceVtbl *secondary_vtbl;
    ULONG refs;
};

static HRESULT WINAPI dual_primary_qi(void *iface, const GUID *riid, void **ppv) {
    DualObj *self = (DualObj *)iface;
    if (!ppv) return E_POINTER;
    if (memcmp(riid, &G_IID_IUNKNOWN, sizeof(GUID)) == 0) {
        self->refs++;
        void *canon = (void *)&self->primary_vtbl;
        memcpy(ppv, &canon, sizeof(canon));
        return S_OK;
    }
    void *z = NULL;
    memcpy(ppv, &z, sizeof(z));
    return E_NOINTERFACE;
}

static ULONG WINAPI dual_primary_addref(void *iface) {
    DualObj *self = (DualObj *)iface;
    return ++self->refs;
}

static ULONG WINAPI dual_primary_release(void *iface) {
    DualObj *self = (DualObj *)iface;
    return --self->refs;
}

static DualObj *dual_from_secondary(void *iface) {
    return (DualObj *)((unsigned char *)iface - offsetof(DualObj, secondary_vtbl));
}

static HRESULT WINAPI dual_secondary_qi(void *iface, const GUID *riid, void **ppv) {
    return dual_primary_qi(dual_from_secondary(iface), riid, ppv);
}

static ULONG WINAPI dual_secondary_addref(void *iface) {
    return dual_primary_addref(dual_from_secondary(iface));
}

static ULONG WINAPI dual_secondary_release(void *iface) {
    return dual_primary_release(dual_from_secondary(iface));
}

static const DualIfaceVtbl g_dual_primary_vtbl = {
    dual_primary_qi, dual_primary_addref, dual_primary_release
};
static const DualIfaceVtbl g_dual_secondary_vtbl = {
    dual_secondary_qi, dual_secondary_addref, dual_secondary_release
};

/* --- Disconnect callback COM object (vtable[3] = OnDisconnect(pvCookie)) --- */
typedef struct {
    uint32_t id;
    uint64_t cookie;
} EventEntry;

typedef struct {
    EventEntry items[16];
    size_t count;
} EventLog;

typedef struct DiscCallback DiscCallback;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(DiscCallback *, const GUID *, void **);
    ULONG (WINAPI *AddRef)(DiscCallback *);
    ULONG (WINAPI *Release)(DiscCallback *);
    HRESULT (WINAPI *OnDisconnect)(DiscCallback *, void *);
} DiscCallbackVtbl;

struct DiscCallback {
    const DiscCallbackVtbl *lpVtbl;
    ULONG refs;
    uint32_t id;
    ULONG call_count;
    uint64_t last_cookie;
    EventLog *log;
    void *self_cookie;
    HRESULT self_unreg_hr;
    void *other_cookie;
    HRESULT other_unreg_hr;
    void *reregister_same;
    void *reregister_same_cb;
    HRESULT reregister_same_hr;
    void *reregister_other;
    void *reregister_other_cb;
    void *reregister_other_cookie;
    HRESULT reregister_other_hr;
    void *disconnect_on_addref;
};

static HRESULT WINAPI cb_qi(DiscCallback *self, const GUID *riid, void **ppv) {
    (void)self;
    (void)riid;
    if (!ppv) return E_POINTER;
    void *z = NULL;
    memcpy(ppv, &z, sizeof(z));
    return E_NOINTERFACE;
}

static ULONG WINAPI cb_addref(DiscCallback *self) {
    ULONG refs = ++self->refs;
    if (self->disconnect_on_addref) {
        void *victim = self->disconnect_on_addref;
        self->disconnect_on_addref = NULL;
        (void)g_disconnect(victim, 0);
    }
    return refs;
}

static ULONG WINAPI cb_release(DiscCallback *self) {
    return --self->refs;
}

static HRESULT WINAPI cb_on_disconnect(DiscCallback *self, void *pv_cookie) {
    self->call_count++;
    self->last_cookie = (uint64_t)(uintptr_t)pv_cookie;
    if (self->log && self->log->count < 16) {
        self->log->items[self->log->count].id = self->id;
        self->log->items[self->log->count].cookie = self->last_cookie;
        self->log->count++;
    }
    if (self->self_cookie) {
        void *c = self->self_cookie;
        self->self_cookie = NULL;
        self->self_unreg_hr = g_unreg(c);
    }
    if (self->other_cookie) {
        void *c = self->other_cookie;
        self->other_cookie = NULL;
        self->other_unreg_hr = g_unreg(c);
    }
    if (self->reregister_same) {
        void *obj = self->reregister_same;
        self->reregister_same = NULL;
        void *out = (void *)(uintptr_t)0x1234;
        self->reregister_same_hr =
            g_reg(obj, MSHLFLAGS_NORMAL, self->reregister_same_cb, (void *)(uintptr_t)0x5a5a, &out);
    }
    if (self->reregister_other) {
        void *obj = self->reregister_other;
        self->reregister_other = NULL;
        void *out = NULL;
        self->reregister_other_hr = g_reg(
            obj,
            MSHLFLAGS_NORMAL,
            self->reregister_other_cb,
            (void *)(uintptr_t)0x77778888ULL,
            &out);
        self->reregister_other_cookie = out;
    }
    return S_OK;
}

static const DiscCallbackVtbl g_cb_vtbl = {
    cb_qi, cb_addref, cb_release, cb_on_disconnect
};

static const DiscCallbackVtbl g_null_slot3_vtbl = {
    cb_qi, cb_addref, cb_release, NULL
};

static void init_cb(DiscCallback *cb, uint32_t id, EventLog *log) {
    memset(cb, 0, sizeof(*cb));
    cb->lpVtbl = &g_cb_vtbl;
    cb->refs = 1;
    cb->id = id;
    cb->log = log;
}

int main(void) {
    HMODULE combase = LoadLibraryA("combase.dll");
    CHECK(combase != NULL);

    GET(combase, reg_disc_cb_fn, InternalCoRegisterDisconnectCallback);
    GET(combase, unreg_disc_cb_fn, InternalCoUnregisterDisconnectCallback);
    GET(combase, co_init_ex_fn, CoInitializeEx);
    GET(combase, co_uninit_fn, CoUninitialize);
    GET(combase, co_disconnect_fn, CoDisconnectObject);
    GET(combase, co_inc_mta_fn, CoIncrementMTAUsage);
    GET(combase, co_dec_mta_fn, CoDecrementMTAUsage);

    g_reg = pInternalCoRegisterDisconnectCallback;
    g_unreg = pInternalCoUnregisterDisconnectCallback;
    g_disconnect = pCoDisconnectObject;

    SimpleObj obj = { &g_simple_vtbl, 1, 0, 0 };
    SimpleObj no_marshal = { &g_simple_vtbl, 1, 1, 0 };
    DiscCallback cb;
    init_cb(&cb, 0, NULL);

    /* 1. Pre-initialization and argument validation. */
    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    CHECK(ro_page != NULL);

    void *reg = (void *)(uintptr_t)0x1234;
    CHECK(g_reg(&obj, MSHLFLAGS_NORMAL, &cb, NULL, NULL) == E_POINTER);
    CHECK(g_reg(&obj, MSHLFLAGS_NORMAL, &cb, NULL, (void **)ro_page) == E_POINTER);
    CHECK(g_reg(&obj, 0x40UL, &cb, NULL, &reg) == E_INVALIDARG);
    CHECK(reg == NULL);

    reg = (void *)(uintptr_t)0x1234;
    CHECK(g_reg(&obj, MSHLFLAGS_NORMAL, &cb, NULL, &reg) == CO_E_NOTINITIALIZED);
    CHECK(reg == NULL);

    CHECK(g_unreg(NULL) == E_INVALIDARG);
    CHECK(g_unreg((void *)(uintptr_t)0xdeadbeefULL) == E_INVALIDARG);

    /* 2. STA validation: NULL object, NULL/malformed callbacks, INoMarshal. */
    CHECK(pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK);

    CHECK(g_reg(NULL, MSHLFLAGS_NORMAL, &cb, NULL, &reg) == E_UNEXPECTED);
    CHECK(g_reg(&obj, MSHLFLAGS_NORMAL, NULL, NULL, &reg) == E_INVALIDARG);

    DiscCallback null_slot_cb;
    init_cb(&null_slot_cb, 0, NULL);
    null_slot_cb.lpVtbl = &g_null_slot3_vtbl;
    CHECK(g_reg(&obj, MSHLFLAGS_NORMAL, &null_slot_cb, NULL, &reg) == E_NOTIMPL);
    CHECK(null_slot_cb.refs == 1);

    unsigned char non_exec_byte = 0xc3;
    uintptr_t bad_slot3_vtbl[4] = {
        (uintptr_t)cb_qi,
        (uintptr_t)cb_addref,
        (uintptr_t)cb_release,
        (uintptr_t)&non_exec_byte
    };
    DiscCallback bad_slot_cb;
    init_cb(&bad_slot_cb, 0, NULL);
    bad_slot_cb.lpVtbl = (const DiscCallbackVtbl *)(const void *)bad_slot3_vtbl;
    CHECK(g_reg(&obj, MSHLFLAGS_NORMAL, &bad_slot_cb, NULL, &reg) == E_POINTER);
    CHECK(bad_slot_cb.refs == 1);

    CHECK(g_reg(&no_marshal, MSHLFLAGS_NORMAL, &cb, NULL, &reg) == CO_E_NOT_SUPPORTED);
    CHECK(cb.refs == 1);

    /* 3. Unaligned out-pointer, refcount accounting, and unregister before disconnect. */
    BYTE raw[10];
    memset(raw, 0xA5, sizeof(raw));
    CHECK(g_reg(&obj, MSHLFLAGS_NOPING, &cb, (void *)(uintptr_t)0x42, (void **)(raw + 1)) == S_OK);
    CHECK(raw[0] == 0xA5 && raw[9] == 0xA5);
    void *cookie = NULL;
    memcpy(&cookie, raw + 1, sizeof(cookie));
    CHECK(cookie != NULL);
    CHECK(cb.refs == 2);
    CHECK(obj.refs == 1);

    CHECK(g_unreg(cookie) == S_OK);
    CHECK(cb.refs == 1);
    CHECK(g_unreg(cookie) == E_INVALIDARG);
    CHECK(g_disconnect(&obj, 0) == S_OK);
    CHECK(cb.call_count == 0);

    /* 4. Multi-interface canonical identity + LIFO order + 64-bit cookie + post-disconnect unregister. */
    DualObj dual = { &g_dual_primary_vtbl, &g_dual_secondary_vtbl, 1 };
    void *primary = (void *)&dual.primary_vtbl;
    void *secondary = (void *)&dual.secondary_vtbl;
    EventLog log;
    memset(&log, 0, sizeof(log));
    DiscCallback cb1, cb2, cb3;
    init_cb(&cb1, 1, &log);
    init_cb(&cb2, 2, &log);
    init_cb(&cb3, 3, &log);

    void *c1 = NULL, *c2 = NULL, *c3 = NULL;
    const uint64_t ctx1 = 0x1122334455667788ULL;
    const uint64_t ctx2 = 0x8877665544332211ULL;
    CHECK(g_reg(primary, MSHLFLAGS_NORMAL, &cb1, (void *)(uintptr_t)ctx1, &c1) == S_OK);
    CHECK(g_reg(secondary, MSHLFLAGS_NORMAL, &cb2, (void *)(uintptr_t)ctx2, &c2) == S_OK);
    CHECK(g_reg(primary, MSHLFLAGS_NORMAL, &cb3, (void *)(uintptr_t)0x99, &c3) == S_OK);
    CHECK(g_unreg(c3) == S_OK);
    CHECK(cb3.refs == 1);

    CHECK(g_disconnect(secondary, 0) == S_OK);
    CHECK(log.count == 2);
    CHECK(log.items[0].id == 2 && log.items[0].cookie == ctx2);
    CHECK(log.items[1].id == 1 && log.items[1].cookie == ctx1);
    CHECK(cb1.refs == 1 && cb2.refs == 1);
    CHECK(dual.refs == 1);

    /* Post-disconnect unregister succeeds without double-releasing. */
    CHECK(g_unreg(c1) == S_OK);
    CHECK(g_unreg(c2) == S_OK);
    CHECK(cb1.refs == 1 && cb2.refs == 1);
    CHECK(g_unreg(c1) == E_INVALIDARG);

    /* Re-registering after disconnect works. */
    void *c4 = NULL;
    CHECK(g_reg(primary, MSHLFLAGS_NORMAL, &cb1, (void *)(uintptr_t)0xabcd, &c4) == S_OK);
    CHECK(g_disconnect(primary, 0) == S_OK);
    CHECK(log.count == 3);
    CHECK(log.items[2].id == 1 && log.items[2].cookie == 0xabcd);
    CHECK(g_unreg(c4) == S_OK);

    pCoUninitialize();

    /* 5. Reentrancy inside OnDisconnect + AddRef, and shared MTA teardown cleanup. */
    CHECK(pCoInitializeEx(NULL, COINIT_MULTITHREADED) == S_OK);
    void *mta_usage = NULL;
    CHECK(pCoIncrementMTAUsage(&mta_usage) == S_OK);

    SimpleObj obj_x = { &g_simple_vtbl, 1, 0, 0 };
    SimpleObj obj_y = { &g_simple_vtbl, 1, 0, 0 };
    DiscCallback rx1, rx2, ry, r_addref;
    init_cb(&rx1, 10, NULL);
    init_cb(&rx2, 20, NULL);
    init_cb(&ry, 30, NULL);
    init_cb(&r_addref, 40, NULL);

    void *cx1 = NULL, *cx2 = NULL;
    CHECK(g_reg(&obj_x, MSHLFLAGS_NORMAL, &rx1, (void *)(uintptr_t)1, &cx1) == S_OK);
    CHECK(g_reg(&obj_x, MSHLFLAGS_NORMAL, &rx2, (void *)(uintptr_t)2, &cx2) == S_OK);

    rx2.self_cookie = cx2;
    rx2.other_cookie = cx1;
    rx2.reregister_same = &obj_x;
    rx2.reregister_same_cb = &rx1;
    rx2.reregister_other = &obj_y;
    rx2.reregister_other_cb = &ry;

    CHECK(g_disconnect(&obj_x, 0) == S_OK);
    CHECK(rx2.call_count == 1 && rx2.last_cookie == 2);
    CHECK(rx1.call_count == 0);
    CHECK(rx2.self_unreg_hr == S_OK);
    CHECK(rx2.other_unreg_hr == S_OK);
    CHECK(rx2.reregister_same_hr == E_UNEXPECTED);
    CHECK(rx2.reregister_other_hr == S_OK);
    CHECK(rx2.reregister_other_cookie != NULL);
    CHECK(rx1.refs == 1 && rx2.refs == 1 && ry.refs == 2);

    /* Reentrant CoDisconnectObject inside AddRef aborts registration cleanly. */
    r_addref.disconnect_on_addref = &obj_x;
    void *c_abort = (void *)(uintptr_t)0x1234;
    CHECK(g_reg(&obj_x, MSHLFLAGS_NORMAL, &r_addref, (void *)(uintptr_t)0x99, &c_abort) == E_UNEXPECTED);
    CHECK(c_abort == NULL);
    CHECK(r_addref.refs == 1);

    /* Shared MTA keeps ry alive past CoUninitialize until CoDecrementMTAUsage. */
    pCoUninitialize();
    CHECK(ry.call_count == 0 && ry.refs == 2);

    CHECK(pCoDecrementMTAUsage(mta_usage) == S_OK);
    CHECK(ry.call_count == 1 && ry.last_cookie == 0x77778888ULL);
    CHECK(ry.refs == 1);

    /* Unregistering fired cookie after apartment teardown succeeds without double-release. */
    CHECK(g_unreg(rx2.reregister_other_cookie) == S_OK);
    CHECK(ry.refs == 1);
    CHECK(g_unreg(rx2.reregister_other_cookie) == E_INVALIDARG);

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) != 0);
    puts("PASS zero_cleanup58");
    return 0;
}
