// Dynamic Win64 guest test for remaining verified local rpcrt4.dll exports
// implemented in crates/win32-rt/src/misc/rpcrt4/rpc58.rs:
//   NdrStubInitializeMarshall
//   NdrpGetTypeGenCookie / NdrpReleaseTypeGenCookie
//   NdrpGetTypeFormatString / NdrpReleaseTypeFormatString
//   NdrpVarVtOfTypeDesc / NdrpGetProcFormatString
//   NdrpCreateProxy / NdrpCreateStub
//   I_RpcParseSecurity
//   I_RpcTransConnectionAllocatePacket / ReallocPacket / FreePacket
//   I_RpcTransGetThreadEvent
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define RPC_OK                  0L
#define RPC_INVALID_ARG         87L
#define RPC_NO_BINDINGS         1718L
#define RPC_INVALID_NET_OPT     1724L
#define RPC_NO_CALL_ACTIVE      1725L
#define RPC_CANNOT_SUPPORT      1764L

#define HR_OK                   ((HRESULT)0x00000000L)
#define HR_POINTER              ((HRESULT)0x80004003L)
#define HR_INVALIDARG           ((HRESULT)0x80070057L)
#define HR_BADVARTYPE           ((HRESULT)0x80020008L)

#define VT_I4_                  3u
#define VT_R8_                  5u
#define VT_DISPATCH_            9u
#define VT_UI4_                 19u
#define VT_INT_                 22u
#define VT_UINT_                23u
#define VT_VOID_                24u
#define VT_PTR_                 26u
#define VT_SAFEARRAY_           27u
#define VT_USERDEFINED_         29u
#define VT_INTERFACE_           0x49u
#define VT_ARRAY_               0x2000u
#define VT_BYREF_               0x4000u

#define OFF_STUB_BUFLEN         0x28u
#define OFF_STUB_FULLPTR        0x50u
#define OFF_STUB_STACKTOP       0x88u
#define OFF_STUB_BITFIELDS      0xc0u
#define OFF_STUB_DESTCTX        0xc4u
#define OFF_STUB_PVDESTCTX      0xc8u

typedef struct {
    uint32_t Data1;
    uint16_t Data2;
    uint16_t Data3;
    uint8_t  Data4[8];
} TestGuid;

typedef struct {
    uint64_t u;
    uint16_t vt;
    uint16_t pad[3];
} TestTypeDesc;

typedef struct {
    TestTypeDesc tdesc;
    uint64_t     pparamdescex;
    uint16_t     wParamFlags;
    uint16_t     pad[3];
} TestElemDesc;

typedef struct {
    uint32_t Length;
    uint32_t ImpersonationLevel;
    uint8_t  ContextTrackingMode;
    uint8_t  EffectiveOnly;
    uint8_t  pad[2];
} TestSecQos;

_Static_assert(sizeof(TestGuid) == 16, "TestGuid size");
_Static_assert(sizeof(TestTypeDesc) == 16, "TestTypeDesc size");
_Static_assert(offsetof(TestTypeDesc, vt) == 8, "TestTypeDesc.vt offset");
_Static_assert(sizeof(TestElemDesc) == 32, "TestElemDesc size");
_Static_assert(offsetof(TestElemDesc, wParamFlags) == 24, "TestElemDesc.wParamFlags offset");
_Static_assert(sizeof(TestSecQos) == 12, "TestSecQos size");

typedef void    (WINAPI *fn_NdrStubInitializeMarshall)(void *, void *, void *);
typedef HRESULT (WINAPI *fn_NdrpGetTypeGenCookie)(void **);
typedef HRESULT (WINAPI *fn_NdrpReleaseTypeGenCookie)(void *);
typedef HRESULT (WINAPI *fn_NdrpGetTypeFormatString)(void *, const uint8_t **, uint16_t *);
typedef HRESULT (WINAPI *fn_NdrpReleaseTypeFormatString)(const uint8_t *);
typedef HRESULT (WINAPI *fn_NdrpVarVtOfTypeDesc)(void *, const void *, uint16_t *);
typedef HRESULT (WINAPI *fn_NdrpGetProcFormatString)(void *, void *, const void *, uint16_t, uint8_t *, uint16_t *);
typedef HRESULT (WINAPI *fn_NdrpCreateProxy)(const TestGuid *, void *, void **, void **);
typedef HRESULT (WINAPI *fn_NdrpCreateStub)(const TestGuid *, void *, void **);
typedef long    (WINAPI *fn_I_RpcParseSecurity)(const uint16_t *, void *);
typedef void   *(WINAPI *fn_I_RpcTransConnectionAllocatePacket)(void *, uint32_t);
typedef void    (WINAPI *fn_I_RpcTransConnectionFreePacket)(void *, void *);
typedef long    (WINAPI *fn_I_RpcTransConnectionReallocPacket)(void *, void **, uint32_t, uint32_t);
typedef HANDLE  (WINAPI *fn_I_RpcTransGetThreadEvent)(void);

typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *, uint32_t);
typedef void    (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_CoRegisterClassObject)(const TestGuid *, void *, uint32_t, uint32_t, uint32_t *);
typedef HRESULT (WINAPI *fn_CoRevokeClassObject)(uint32_t);
typedef HRESULT (WINAPI *fn_CoRegisterPSClsid)(const TestGuid *, const TestGuid *);

static void wr_u32(uint8_t *b, size_t o, uint32_t v) { memcpy(b + o, &v, 4); }
static uint32_t rd_u32(const uint8_t *b, size_t o) { uint32_t v = 0; memcpy(&v, b + o, 4); return v; }
static uint16_t rd_u16(const uint8_t *b, size_t o) { uint16_t v = 0; memcpy(&v, b + o, 2); return v; }
static void wr_ptr(uint8_t *b, size_t o, const void *p) { uintptr_t v = (uintptr_t)p; memcpy(b + o, &v, 8); }
static uintptr_t rd_ptr(const uint8_t *b, size_t o) { uintptr_t v = 0; memcpy(&v, b + o, 8); return v; }

// ---- Fake IRpcChannelBuffer ----
static unsigned g_dest_ctx_calls = 0;

static HRESULT WINAPI fake_qi(void *self, const TestGuid *riid, void **ppv) {
    (void)riid;
    *ppv = self;
    return HR_OK;
}
static uint32_t WINAPI fake_addref(void *self) { (void)self; return 2; }
static uint32_t WINAPI fake_release(void *self) { (void)self; return 1; }
static HRESULT WINAPI fake_get_dest_ctx(void *self, uint32_t *pdw, void **ppv) {
    (void)self;
    g_dest_ctx_calls++;
    *pdw = 3u;
    *ppv = (void *)(uintptr_t)0x2468ace0ULL;
    return HR_OK;
}

static void *g_channel_vtbl[8] = {
    (void *)fake_qi, (void *)fake_addref, (void *)fake_release,
    NULL, NULL, NULL, (void *)fake_get_dest_ctx, NULL
};

// ---- Fake ITypeInfo ----
typedef struct {
    void **vtbl;
    uint32_t kind;
    uint16_t flags;
    uint16_t alias_vt;
    TestGuid iid;
} FakeTypeInfo;

static unsigned g_ti_releases = 0;
static unsigned g_ta_releases = 0;
static void *g_ti_child_vtbl[21];

static uint32_t WINAPI ti_child_release(void *self) {
    g_ti_releases++;
    free(self);
    return 0;
}

static HRESULT WINAPI ti_get_type_attr(void *self, uint8_t **pp_attr) {
    const FakeTypeInfo *ti = (const FakeTypeInfo *)self;
    uint8_t *attr = (uint8_t *)calloc(1, 96);
    if (!attr) return (HRESULT)0x8007000EL;
    memcpy(attr, &ti->iid, 16);
    wr_u32(attr, 0x2c, ti->kind);
    memcpy(attr + 0x3a, &ti->flags, 2);
    memcpy(attr + 0x48, &ti->alias_vt, 2);
    *pp_attr = attr;
    return HR_OK;
}

static void WINAPI ti_release_type_attr(void *self, uint8_t *attr) {
    (void)self;
    g_ta_releases++;
    free(attr);
}

static HRESULT WINAPI ti_get_ref_type_info(void *self, uint32_t href, void **pp_ti) {
    (void)self;
    FakeTypeInfo *c = (FakeTypeInfo *)calloc(1, sizeof(FakeTypeInfo));
    if (!c) return (HRESULT)0x8007000EL;
    c->vtbl = g_ti_child_vtbl;
    if (href == 1) {
        c->kind = 0; // TKIND_ENUM
    } else if (href == 2) {
        c->kind = 3; // TKIND_INTERFACE
        memset(&c->iid, 0x58, 16);
    } else if (href == 3) {
        c->kind = 4; // TKIND_DISPATCH (non-dual)
    } else if (href == 4) {
        c->kind = 4; // TKIND_DISPATCH (dual)
        c->flags = 0x40;
        memset(&c->iid, 0x77, 16);
    } else if (href == 5) {
        c->kind = 6; // TKIND_ALIAS -> VT_INT
        c->alias_vt = VT_INT_;
    } else {
        free(c);
        return HR_INVALIDARG;
    }
    *pp_ti = c;
    return HR_OK;
}

static void *g_ti_root_vtbl[21] = {
    (void *)fake_qi, (void *)fake_addref, (void *)fake_release,
    (void *)ti_get_type_attr,
    NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
    (void *)ti_get_ref_type_info,
    NULL, NULL, NULL, NULL,
    (void *)ti_release_type_attr,
    NULL
};

// ---- Fake IPSFactoryBuffer & punkOuter ----
static unsigned g_ps_proxy_calls = 0;
static unsigned g_ps_stub_calls = 0;
static unsigned g_outer_releases = 0;

static HRESULT WINAPI ps_create_proxy(
    void *self, void *outer, const TestGuid *riid, void **pp_proxy, void **ppv) {
    (void)self; (void)outer; (void)riid;
    g_ps_proxy_calls++;
    *pp_proxy = (void *)(uintptr_t)0x12340001ULL;
    *ppv = (void *)(uintptr_t)0x12340002ULL;
    return HR_OK;
}

static HRESULT WINAPI ps_create_stub(
    void *self, const TestGuid *riid, void *server, void **pp_stub) {
    (void)self; (void)riid; (void)server;
    g_ps_stub_calls++;
    *pp_stub = (void *)(uintptr_t)0x12340003ULL;
    return HR_OK;
}

static uint32_t WINAPI outer_release(void *self) {
    (void)self;
    g_outer_releases++;
    return 1;
}

static void *g_ps_vtbl[5] = {
    (void *)fake_qi, (void *)fake_addref, (void *)fake_release,
    (void *)ps_create_proxy, (void *)ps_create_stub
};

static void *g_outer_vtbl[3] = {
    (void *)fake_qi, (void *)fake_addref, (void *)outer_release
};

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    HMODULE combase = LoadLibraryW(L"combase.dll");
    CHECK(k32 && rpc && combase);
    CHECK(is_port_builtin(k32) && is_port_builtin(rpc));

    GET(rpc, fn_NdrStubInitializeMarshall, NdrStubInitializeMarshall);
    GET(rpc, fn_NdrpGetTypeGenCookie, NdrpGetTypeGenCookie);
    GET(rpc, fn_NdrpReleaseTypeGenCookie, NdrpReleaseTypeGenCookie);
    GET(rpc, fn_NdrpGetTypeFormatString, NdrpGetTypeFormatString);
    GET(rpc, fn_NdrpReleaseTypeFormatString, NdrpReleaseTypeFormatString);
    GET(rpc, fn_NdrpVarVtOfTypeDesc, NdrpVarVtOfTypeDesc);
    GET(rpc, fn_NdrpGetProcFormatString, NdrpGetProcFormatString);
    GET(rpc, fn_NdrpCreateProxy, NdrpCreateProxy);
    GET(rpc, fn_NdrpCreateStub, NdrpCreateStub);
    GET(rpc, fn_I_RpcParseSecurity, I_RpcParseSecurity);
    GET(rpc, fn_I_RpcTransConnectionAllocatePacket, I_RpcTransConnectionAllocatePacket);
    GET(rpc, fn_I_RpcTransConnectionFreePacket, I_RpcTransConnectionFreePacket);
    GET(rpc, fn_I_RpcTransConnectionReallocPacket, I_RpcTransConnectionReallocPacket);
    GET(rpc, fn_I_RpcTransGetThreadEvent, I_RpcTransGetThreadEvent);

    GET(combase, fn_CoInitializeEx, CoInitializeEx);
    GET(combase, fn_CoUninitialize, CoUninitialize);
    GET(combase, fn_CoRegisterClassObject, CoRegisterClassObject);
    GET(combase, fn_CoRevokeClassObject, CoRevokeClassObject);
    GET(combase, fn_CoRegisterPSClsid, CoRegisterPSClsid);

    // 1. NdrStubInitializeMarshall with odd-aligned stub message
    uint8_t stub_raw[324];
    memset(stub_raw, 0, sizeof(stub_raw));
    uint8_t *stub = stub_raw + 1;
    wr_u32(stub, OFF_STUB_BUFLEN, 0x1234u);
    wr_u32(stub, OFF_STUB_FULLPTR, 0x55u);
    wr_ptr(stub, OFF_STUB_STACKTOP, (void *)(uintptr_t)0xdeadbeefULL);
    wr_u32(stub, OFF_STUB_BITFIELDS, 0x00000007u);

    void *channel_obj = (void *)g_channel_vtbl;
    pNdrStubInitializeMarshall(NULL, stub, &channel_obj);
    CHECK(g_dest_ctx_calls == 1);
    CHECK(rd_u32(stub, OFF_STUB_BITFIELDS) == 0x00000005u);
    CHECK(rd_u32(stub, OFF_STUB_BUFLEN) == 0u);
    CHECK(rd_u32(stub, OFF_STUB_FULLPTR) == 0u);
    CHECK(rd_ptr(stub, OFF_STUB_STACKTOP) == 0u);
    CHECK(rd_u32(stub, OFF_STUB_DESTCTX) == 3u);
    CHECK(rd_ptr(stub, OFF_STUB_PVDESTCTX) == 0x2468ace0ULL);

    // 2. TypeGenCookie + VarVtOfTypeDesc + GetProcFormatString
    memcpy(g_ti_child_vtbl, g_ti_root_vtbl, sizeof(g_ti_root_vtbl));
    g_ti_child_vtbl[2] = (void *)ti_child_release;
    FakeTypeInfo root_ti;
    memset(&root_ti, 0, sizeof(root_ti));
    root_ti.vtbl = g_ti_root_vtbl;

    CHECK(pNdrpGetTypeGenCookie(NULL) == HR_POINTER);
    CHECK(pNdrpReleaseTypeGenCookie(NULL) == HR_OK);
    CHECK(pNdrpReleaseTypeFormatString(NULL) == HR_OK);

    void *cookie = NULL;
    CHECK(pNdrpGetTypeGenCookie(&cookie) == HR_OK && cookie != NULL);

    const uint8_t *base_fmt = NULL;
    uint16_t base_len = 0;
    CHECK(pNdrpGetTypeFormatString(cookie, &base_fmt, &base_len) == HR_OK);
    CHECK(base_fmt != NULL && base_len >= 16);
    CHECK(pNdrpReleaseTypeFormatString(base_fmt) == HR_OK);

    TestTypeDesc td;
    memset(&td, 0, sizeof(td));
    uint16_t vt = 0;
    td.vt = VT_INT_;
    CHECK(pNdrpVarVtOfTypeDesc(&root_ti, &td, &vt) == HR_OK && vt == VT_I4_);
    td.vt = VT_UINT_;
    CHECK(pNdrpVarVtOfTypeDesc(&root_ti, &td, &vt) == HR_OK && vt == VT_UI4_);
    td.vt = VT_VOID_;
    CHECK(pNdrpVarVtOfTypeDesc(&root_ti, &td, &vt) == HR_BADVARTYPE);

    // VT_SAFEARRAY(VT_I4) -> VT_ARRAY | VT_I4
    TestTypeDesc td_i4;
    memset(&td_i4, 0, sizeof(td_i4));
    td_i4.vt = VT_I4_;
    td.u = (uint64_t)(uintptr_t)&td_i4;
    td.vt = VT_SAFEARRAY_;
    CHECK(pNdrpVarVtOfTypeDesc(&root_ti, &td, &vt) == HR_OK && vt == (VT_ARRAY_ | VT_I4_));

    // VT_USERDEFINED -> enum / interface / disp / dual / alias
    td.vt = VT_USERDEFINED_;
    td.u = 1; CHECK(pNdrpVarVtOfTypeDesc(&root_ti, &td, &vt) == HR_OK && vt == VT_I4_);
    td.u = 2; CHECK(pNdrpVarVtOfTypeDesc(&root_ti, &td, &vt) == HR_OK && vt == VT_INTERFACE_);
    td.u = 3; CHECK(pNdrpVarVtOfTypeDesc(&root_ti, &td, &vt) == HR_OK && vt == VT_DISPATCH_);
    td.u = 4; CHECK(pNdrpVarVtOfTypeDesc(&root_ti, &td, &vt) == HR_OK && vt == VT_INTERFACE_);
    td.u = 5; CHECK(pNdrpVarVtOfTypeDesc(&root_ti, &td, &vt) == HR_OK && vt == VT_I4_);

    // IFoo** -> VT_BYREF | VT_INTERFACE
    TestTypeDesc td_if = { 2, VT_USERDEFINED_, {0, 0, 0} };
    TestTypeDesc td_p1 = { (uint64_t)(uintptr_t)&td_if, VT_PTR_, {0, 0, 0} };
    TestTypeDesc td_p2 = { (uint64_t)(uintptr_t)&td_p1, VT_PTR_, {0, 0, 0} };
    CHECK(pNdrpVarVtOfTypeDesc(&root_ti, &td_p2, &vt) == HR_OK && vt == (VT_BYREF_ | VT_INTERFACE_));

    // NdrpGetProcFormatString: [in] double, [out, retval] IFoo**
    TestElemDesc elems[2];
    memset(elems, 0, sizeof(elems));
    elems[0].tdesc.vt = VT_R8_;
    elems[0].wParamFlags = 1u; // PARAMFLAG_FIN
    elems[1].tdesc = td_p2;
    elems[1].wParamFlags = 0x0au; // FOUT | FRETVAL

    uint8_t funcdesc[88];
    memset(funcdesc, 0, sizeof(funcdesc));
    wr_ptr(funcdesc, 0x10, elems);
    int16_t cparams = 2;
    memcpy(funcdesc + 0x24, &cparams, 2);

    uint8_t proc_fmt[128];
    uint16_t proc_len = 0;
    CHECK(pNdrpGetProcFormatString(cookie, &root_ti, funcdesc, 7, proc_fmt, &proc_len) == HR_OK);
    CHECK(proc_len == 26 + 3 * 6);
    CHECK(proc_fmt[0] == 0x33u && proc_fmt[1] == 0x6cu);
    CHECK(rd_u16(proc_fmt, 6) == 7u && rd_u16(proc_fmt, 8) == 32u);
    CHECK(proc_fmt[15] == 3u && proc_fmt[16] == 0x0au);
    CHECK(rd_u16(proc_fmt, 24) == 0x0008u); // Win64 double float_mask slot 1

    const uint8_t *grown_fmt = NULL;
    uint16_t grown_len = 0;
    CHECK(pNdrpGetTypeFormatString(cookie, &grown_fmt, &grown_len) == HR_OK);
    CHECK(grown_fmt != NULL && grown_fmt != base_fmt && grown_len > base_len);
    CHECK(pNdrpReleaseTypeFormatString(grown_fmt) == HR_OK);
    CHECK(pNdrpReleaseTypeGenCookie(cookie) == HR_OK);
    CHECK(g_ti_releases >= 7 && g_ta_releases >= 7);

    // 3. NdrpCreateProxy & NdrpCreateStub via CoRegisterClassObject + CoRegisterPSClsid
    HRESULT init_hr = pCoInitializeEx(NULL, 0);
    TestGuid test_iid = { 0x58581001u, 0x2222u, 0x3333u, {1,2,3,4,5,6,7,8} };
    TestGuid test_clsid = { 0x58581002u, 0x4444u, 0x5555u, {8,7,6,5,4,3,2,1} };
    void *ps_obj = (void *)g_ps_vtbl;
    void *outer_obj = (void *)g_outer_vtbl;
    uint32_t reg_cookie = 0;
    CHECK(pCoRegisterClassObject(&test_clsid, &ps_obj, 1u, 1u, &reg_cookie) == HR_OK);
    CHECK(pCoRegisterPSClsid(&test_iid, &test_clsid) == HR_OK);

    void *out_proxy = NULL, *out_iface = NULL, *out_stub = NULL;
    CHECK(pNdrpCreateProxy(&test_iid, &outer_obj, &out_proxy, &out_iface) == HR_OK);
    CHECK((uintptr_t)out_proxy == 0x12340001ULL && (uintptr_t)out_iface == 0x12340002ULL);
    CHECK(g_ps_proxy_calls == 1 && g_outer_releases == 1);

    CHECK(pNdrpCreateStub(&test_iid, NULL, &out_stub) == HR_OK);
    CHECK((uintptr_t)out_stub == 0x12340003ULL && g_ps_stub_calls == 1);

    pCoRevokeClassObject(reg_cookie);
    if (init_hr >= 0) pCoUninitialize();

    // 4. I_RpcParseSecurity (odd-aligned output + case-insensitivity + error path)
    uint8_t qos_raw[14];
    memset(qos_raw, 0xaa, sizeof(qos_raw));
    uint8_t *qos_p = qos_raw + 1;
    CHECK(pI_RpcParseSecurity(L"security=impersonation dynamic true", qos_p) == RPC_OK);
    CHECK(rd_u32(qos_p, 0) == 12u && rd_u32(qos_p, 4) == 2u && qos_p[8] == 1u && qos_p[9] == 1u);
    CHECK(qos_raw[0] == 0xaau && qos_raw[13] == 0xaau);

    CHECK(pI_RpcParseSecurity(L"SECURITY=DELEGATION STATIC FALSE", qos_p) == RPC_OK);
    CHECK(rd_u32(qos_p, 4) == 3u && qos_p[8] == 0u && qos_p[9] == 0u);

    CHECK(pI_RpcParseSecurity(L"security=anonymous dynamic maybe", qos_p) == RPC_INVALID_NET_OPT);

    // 5. I_RpcTransConnection* packet helpers & I_RpcTransGetThreadEvent
    void *pkt = pI_RpcTransConnectionAllocatePacket(NULL, 16u);
    CHECK(pkt != NULL);
    memcpy(pkt, "RPC58_PACKET_001", 16);
    CHECK(pI_RpcTransConnectionReallocPacket(NULL, &pkt, 16u, 64u) == RPC_OK);
    CHECK(pkt != NULL && memcmp(pkt, "RPC58_PACKET_001", 16) == 0);
    pI_RpcTransConnectionFreePacket(NULL, pkt);

    HANDLE ev1 = pI_RpcTransGetThreadEvent();
    HANDLE ev2 = pI_RpcTransGetThreadEvent();
    CHECK(ev1 != NULL && ev1 == ev2);
    CHECK(SetEvent(ev1));
    CHECK(WaitForSingleObject(ev1, 0) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(ev1, 0) == WAIT_TIMEOUT);

    CHECK(FreeLibrary(combase));
    CHECK(FreeLibrary(rpc));
    puts("PASS zero_rpc58");
    return 0;
}
