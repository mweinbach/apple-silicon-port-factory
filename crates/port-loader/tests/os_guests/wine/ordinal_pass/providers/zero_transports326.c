// Dynamic Win64 guest test for retail inetcomm.dll disconnected transport COM objects:
//   CreateIMAPTransport2 (ord #5, RVA 0x28160) + CreateIMAPTransport alias (ord #4)
//   CreateNNTPTransport  (ord #6, RVA 0x281b0)
// Exercises genuine QI (including aliased riid == ppv and cross-interface rejection),
// disconnected IInternetTransport state (GetIXPType, GetStatus, IsState, GetServerInfo,
// InetServerFromAccount, Connect, Disconnect, DropConnection, HandsOffCallback),
// guest COM callback ownership + reentrancy + mid-AddRef vtable corruption rejection,
// unaligned outputs, 0x4000-stride guard-page boundary checks, private COM header
// overlap & tamper rejection, IIMAPTransport2 51-slot stateful local actions
// (NewIRangeList, MsgSeqNumToUID table, RFC 3501 modified UTF-7 codecs + fallback,
// SetTransportFlags, InitNew/InitNewW, SetDefaultCBHandler, ResetWindow) and honest
// refusal of unavailable network/credential methods, plus INNTPTransport2 35-slot
// lifecycle (InitNew/InitNewW, HandsOffCallback, ReleaseResponse/ReleaseResponse2,
// ResetWindow, and honest disconnected command refusals).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define Z_S_OK                    ((HRESULT)0x00000000L)
#define Z_S_FALSE                 ((HRESULT)0x00000001L)
#define Z_E_NOTIMPL               ((HRESULT)0x80004001L)
#define Z_E_NOINTERFACE           ((HRESULT)0x80004002L)
#define Z_E_POINTER               ((HRESULT)0x80004003L)
#define Z_E_FAIL                  ((HRESULT)0x80004005L)
#define Z_E_UNEXPECTED            ((HRESULT)0x8000FFFFL)
#define Z_OLE_E_BLANK             ((HRESULT)0x80040007L)
#define Z_E_INVALIDARG            ((HRESULT)0x80070057L)
#define Z_IXP_E_NOT_CONNECTED     ((HRESULT)0x800CCC05L)
#define Z_IXP_E_NOT_INIT          ((HRESULT)0x800CCC0CL)
#define Z_IXP_E_FAILED_TO_CONNECT ((HRESULT)0x800CCC0EL)
#define Z_IMAP_E_NOT_CONNECTED    ((HRESULT)0x800CCCDEL)
#define Z_IMAP_S_FALLBACK_UTF7    ((HRESULT)0x000CCCE1L)

#define Z_IXP_NNTP                0u
#define Z_IXP_IMAP                3u
#define Z_IXP_DISCONNECTED        8u

#define Z_IXP_IS_CONNECTED        0u
#define Z_IXP_IS_BUSY             1u
#define Z_IXP_IS_READY            2u
#define Z_IXP_IS_AUTHENTICATED    3u

#define Z_INETSERVER_SIZE         0x518u
#define Z_NNTPRESPONSE_SIZE       0x60u
#define Z_PAGE_STRIDE             0x4000u

static const GUID Z_IID_IUnknown =
    { 0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID Z_IID_IInternetTransport =
    { 0x1f636c01, 0x364e, 0x11d0, { 0x81, 0xd3, 0x00, 0xc0, 0x4f, 0xd8, 0x5a, 0xb4 } };
static const GUID Z_IID_IIMAPTransport =
    { 0xe9e9d8a8, 0x4edd, 0x11d0, { 0x87, 0x4f, 0x00, 0xaa, 0x00, 0x53, 0x0e, 0xe9 } };
static const GUID Z_IID_IIMAPTransport2 =
    { 0xda8283c0, 0x37c5, 0x11d2, { 0xac, 0xd9, 0x00, 0x80, 0xc7, 0xb6, 0xe3, 0xc5 } };
static const GUID Z_IID_IIMAPTransport3 =
    { 0xcee230c2, 0x70cd, 0x47bc, { 0xaa, 0xb3, 0xc5, 0x9d, 0x68, 0xf9, 0x14, 0xbc } };
static const GUID Z_IID_INNTPTransport =
    { 0x0df2c7e5, 0x3435, 0x11d0, { 0x81, 0xd0, 0x00, 0xc0, 0x4f, 0xd8, 0x5a, 0xb4 } };
static const GUID Z_IID_INNTPTransport2 =
    { 0x0df2c7ed, 0x3435, 0x11d0, { 0x81, 0xd0, 0x00, 0xc0, 0x4f, 0xd8, 0x5a, 0xb4 } };
static const GUID Z_IID_INNTPTransport3 =
    { 0xdf8350e6, 0x4b31, 0x4e08, { 0x82, 0xd4, 0x65, 0xed, 0xca, 0xc6, 0x01, 0x7c } };
static const GUID Z_IID_IRangeList =
    { 0x8c438160, 0x4ef6, 0x11d0, { 0x87, 0x4f, 0x00, 0xaa, 0x00, 0x53, 0x0e, 0xe9 } };
static const GUID Z_IID_UnknownBad =
    { 0x11111111, 0x2222, 0x3333, { 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb } };

typedef struct ComIface {
    void **lpVtbl;
} ComIface;

typedef HRESULT (WINAPI *fn_CreateTransport)(void **);
typedef void    (WINAPI *fn_CoTaskMemFree)(void *);

// IUnknown + IInternetTransport slot prototypes
typedef HRESULT (WINAPI *fn_QI)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *fn_AddRef)(void *);
typedef ULONG   (WINAPI *fn_Release)(void *);
typedef HRESULT (WINAPI *fn_GetServerInfo)(void *, void *);
typedef DWORD   (WINAPI *fn_GetIXPType)(void *);
typedef HRESULT (WINAPI *fn_IsState)(void *, DWORD);
typedef HRESULT (WINAPI *fn_InetServerFromAccount)(void *, void *, void *);
typedef HRESULT (WINAPI *fn_Connect)(void *, void *, uint8_t, uint8_t);
typedef HRESULT (WINAPI *fn_NoArgHr)(void *);
typedef HRESULT (WINAPI *fn_GetStatus)(void *, DWORD *);
typedef HRESULT (WINAPI *fn_InitNew)(void *, const char *, void *);
typedef HRESULT (WINAPI *fn_InitNewW)(void *, const WCHAR *, void *);

// IMAP-specific slot prototypes
typedef HRESULT (WINAPI *fn_NewIRangeList)(void *, void **);
typedef HRESULT (WINAPI *fn_Capability)(void *, DWORD *);
typedef HRESULT (WINAPI *fn_ImapCmd4)(void *, WPARAM, LPARAM, void *, const char *);
typedef HRESULT (WINAPI *fn_ResizeSeq)(void *, DWORD);
typedef HRESULT (WINAPI *fn_UpdateSeq)(void *, DWORD, DWORD);
typedef HRESULT (WINAPI *fn_RemoveSeq)(void *, DWORD);
typedef HRESULT (WINAPI *fn_SeqToUid)(void *, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_GetSeqArray)(void *, DWORD **, DWORD *);
typedef HRESULT (WINAPI *fn_GetHighest)(void *, DWORD *);
typedef HRESULT (WINAPI *fn_SetDefaultCb)(void *, void *);
typedef HRESULT (WINAPI *fn_SetFlags)(void *, DWORD, DWORD);
typedef HRESULT (WINAPI *fn_MailboxToUtf7)(void *, const void *, char **, DWORD, DWORD);
typedef HRESULT (WINAPI *fn_Utf7ToMailbox)(void *, const char *, void **, DWORD, DWORD);
typedef HRESULT (WINAPI *fn_SetOpt45)(void *, DWORD);
typedef HRESULT (WINAPI *fn_UnicodeToUtf7)(void *, const WCHAR *, char **);
typedef HRESULT (WINAPI *fn_Utf7ToUnicode)(void *, const char *, WCHAR **);

// NNTP-specific slot prototypes
typedef HRESULT (WINAPI *fn_NntpReleaseResp)(void *, void *);

// IRangeList slot prototypes (slots 3..=21)
typedef HRESULT (WINAPI *fn_RL_AddRange)(void *, ULONG, ULONG);
typedef HRESULT (WINAPI *fn_RL_IsInRange)(void *, ULONG);
typedef HRESULT (WINAPI *fn_RL_OutUlong)(void *, ULONG *);

// Guest COM callback object for testing AddRef/Release, reentrancy, and tamper rejection.
typedef struct GuestCallback {
    void **lpVtbl;
    LONG refs;
    LONG addref_calls;
    LONG release_calls;
    void *reenter_imap_handsoff;
    int tamper_vtbl_on_addref;
} GuestCallback;

static HRESULT WINAPI guest_cb_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return Z_E_POINTER;
    *ppv = NULL;
    if (!riid) return Z_E_POINTER;
    if (memcmp(riid, &Z_IID_IUnknown, sizeof(GUID)) == 0) {
        GuestCallback *cb = (GuestCallback *)self;
        cb->refs++;
        cb->addref_calls++;
        *ppv = self;
        return Z_S_OK;
    }
    return Z_E_NOINTERFACE;
}

static ULONG WINAPI guest_cb_addref(void *self) {
    GuestCallback *cb = (GuestCallback *)self;
    cb->addref_calls++;
    cb->refs++;
    if (cb->reenter_imap_handsoff != NULL) {
        void *tr = cb->reenter_imap_handsoff;
        cb->reenter_imap_handsoff = NULL;
        fn_NoArgHr pHandsOff = (fn_NoArgHr)((ComIface *)tr)->lpVtbl[8];
        (void)pHandsOff(tr);
    }
    if (cb->tamper_vtbl_on_addref) {
        cb->tamper_vtbl_on_addref = 0;
        cb->lpVtbl = (void **)(uintptr_t)0x1000u;
    }
    return (ULONG)cb->refs;
}

static ULONG WINAPI guest_cb_release(void *self) {
    GuestCallback *cb = (GuestCallback *)self;
    cb->release_calls++;
    cb->refs--;
    return (ULONG)cb->refs;
}

static void *g_guest_cb_vtbl[3] = {
    (void *)guest_cb_qi,
    (void *)guest_cb_addref,
    (void *)guest_cb_release,
};

static void init_guest_cb(GuestCallback *cb) {
    memset(cb, 0, sizeof(*cb));
    cb->lpVtbl = g_guest_cb_vtbl;
    cb->refs = 1;
}

static uint32_t read_u32_unaligned(const uint8_t *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

int main(void) {
    HMODULE h_inet = LoadLibraryA("inetcomm.dll");
    CHECK(h_inet != NULL);
    HMODULE h_ole = LoadLibraryA("ole32.dll");
    CHECK(h_ole != NULL);
    CHECK(is_port_builtin(h_inet) && is_port_builtin(h_ole));

    GET(h_inet, fn_CreateTransport, CreateIMAPTransport2);
    GET(h_inet, fn_CreateTransport, CreateIMAPTransport);
    GET(h_inet, fn_CreateTransport, CreateNNTPTransport);
    typedef HRESULT (WINAPI *fn_CanUnload)(void);
    GET(h_inet, fn_CanUnload, DllCanUnloadNow);
    CHECK(pDllCanUnloadNow() == Z_S_OK);
    GET(h_ole, fn_CoTaskMemFree, CoTaskMemFree);

    // Allocate a two-page region with a NOACCESS second page to verify full-buffer bounds.
    uint8_t *guard_pair = (uint8_t *)VirtualAlloc(
        NULL, Z_PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    uint8_t *guard_page = guard_pair + Z_PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_page, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    // -----------------------------------------------------------------------
    // 1. Factory negative checks (NULL and guard-page straddling)
    // -----------------------------------------------------------------------
    CHECK(pCreateIMAPTransport2(NULL) == Z_E_INVALIDARG);
    CHECK(pCreateIMAPTransport(NULL) == Z_E_INVALIDARG);
    CHECK(pCreateNNTPTransport(NULL) == Z_E_INVALIDARG);
    CHECK(pCreateIMAPTransport2((void **)(guard_page - 4)) == Z_E_POINTER);
    CHECK(pCreateNNTPTransport((void **)guard_page) == Z_E_POINTER);

    // -----------------------------------------------------------------------
    // 2. IMAP transport (CreateIMAPTransport2, 51 slots) + CreateIMAPTransport alias
    // -----------------------------------------------------------------------
    void *imap = NULL;
    CHECK(pCreateIMAPTransport2(&imap) == Z_S_OK && imap != NULL);
    CHECK(pDllCanUnloadNow() == Z_S_FALSE);
    ComIface *iv = (ComIface *)imap;
    CHECK(((fn_AddRef)iv->lpVtbl[1])(imap) == 2u);
    CHECK(((fn_Release)iv->lpVtbl[2])(imap) == 1u);

    // Genuine QI across all supported IIDs + aliased riid==ppv + cross-QI rejection.
    const GUID *imap_iids[5] = {
        &Z_IID_IUnknown,
        &Z_IID_IInternetTransport,
        &Z_IID_IIMAPTransport,
        &Z_IID_IIMAPTransport2,
        &Z_IID_IIMAPTransport3,
    };
    for (int i = 0; i < 5; i++) {
        void *qi_out = NULL;
        CHECK(((fn_QI)iv->lpVtbl[0])(imap, imap_iids[i], &qi_out) == Z_S_OK);
        CHECK(qi_out == imap);
        CHECK(((fn_Release)iv->lpVtbl[2])(qi_out) == 1u);
    }
    {
        GUID alias_iid = Z_IID_IIMAPTransport2;
        CHECK(((fn_QI)iv->lpVtbl[0])(imap, &alias_iid, (void **)&alias_iid) == Z_S_OK);
        void *aliased_ptr = NULL;
        memcpy(&aliased_ptr, &alias_iid, sizeof(aliased_ptr));
        CHECK(aliased_ptr == imap);
        CHECK(((fn_Release)iv->lpVtbl[2])(aliased_ptr) == 1u);
    }
    {
        void *bad_out = (void *)(uintptr_t)0x1234u;
        CHECK(((fn_QI)iv->lpVtbl[0])(imap, &Z_IID_INNTPTransport, &bad_out) == Z_E_NOINTERFACE);
        CHECK(bad_out == NULL);
        bad_out = (void *)(uintptr_t)0x5678u;
        CHECK(((fn_QI)iv->lpVtbl[0])(imap, &Z_IID_UnknownBad, &bad_out) == Z_E_NOINTERFACE);
        CHECK(bad_out == NULL);
        CHECK(((fn_QI)iv->lpVtbl[0])(imap, &Z_IID_IUnknown, (void **)(guard_page - 4)) == Z_E_POINTER);
    }

    // Disconnected base state, unaligned output, and guard-page checks.
    CHECK(((fn_GetIXPType)iv->lpVtbl[4])(imap) == Z_IXP_IMAP);
    {
        uint8_t status_buf[8];
        memset(status_buf, 0xCC, sizeof(status_buf));
        CHECK(((fn_GetStatus)iv->lpVtbl[11])(imap, (DWORD *)(status_buf + 1)) == Z_S_OK);
        CHECK(read_u32_unaligned(status_buf + 1) == Z_IXP_DISCONNECTED);
        CHECK(((fn_GetStatus)iv->lpVtbl[11])(imap, NULL) == Z_E_INVALIDARG);
        CHECK(((fn_GetStatus)iv->lpVtbl[11])(imap, (DWORD *)(guard_page - 2)) == Z_E_POINTER);
    }
    CHECK(((fn_IsState)iv->lpVtbl[5])(imap, Z_IXP_IS_CONNECTED) == Z_S_FALSE);
    CHECK(((fn_IsState)iv->lpVtbl[5])(imap, Z_IXP_IS_BUSY) == Z_S_FALSE);
    CHECK(((fn_IsState)iv->lpVtbl[5])(imap, Z_IXP_IS_READY) == Z_S_OK);
    CHECK(((fn_IsState)iv->lpVtbl[5])(imap, Z_IXP_IS_AUTHENTICATED) == Z_S_FALSE);
    CHECK(((fn_IsState)iv->lpVtbl[5])(imap, 99u) == Z_S_FALSE);

    // GetServerInfo (0x518 bytes) & InetServerFromAccount & Connect (no networking/credentials).
    {
        uint8_t srv_buf[Z_INETSERVER_SIZE + 4];
        memset(srv_buf, 0x5A, sizeof(srv_buf));
        CHECK(((fn_GetServerInfo)iv->lpVtbl[3])(imap, NULL) == Z_E_INVALIDARG);
        CHECK(((fn_GetServerInfo)iv->lpVtbl[3])(imap, guard_page - (Z_INETSERVER_SIZE - 4)) == Z_E_POINTER);
        CHECK(((fn_GetServerInfo)iv->lpVtbl[3])(imap, srv_buf + 1) == Z_S_OK);
        for (size_t i = 0; i < Z_INETSERVER_SIZE; i++) {
            CHECK(srv_buf[1 + i] == 0);
        }
        memset(srv_buf, 0x77, sizeof(srv_buf));
        // Unverified pAccount pointer is never invoked; output zeroed and E_NOTIMPL returned.
        CHECK(((fn_InetServerFromAccount)iv->lpVtbl[6])(imap, (void *)(uintptr_t)0x1234u, srv_buf + 1) == Z_E_NOTIMPL);
        for (size_t i = 0; i < Z_INETSERVER_SIZE; i++) {
            CHECK(srv_buf[1 + i] == 0);
        }
        CHECK(((fn_Connect)iv->lpVtbl[7])(imap, NULL, 1, 0) == Z_E_INVALIDARG);
        CHECK(((fn_Connect)iv->lpVtbl[7])(imap, guard_page - (Z_INETSERVER_SIZE - 4), 1, 0) == Z_E_POINTER);
        CHECK(((fn_Connect)iv->lpVtbl[7])(imap, srv_buf + 1, 1, 0) == Z_IXP_E_NOT_INIT);
    }

    // Uninitialized control slots.
    CHECK(((fn_NoArgHr)iv->lpVtbl[8])(imap) == Z_S_FALSE);           // HandsOffCallback
    CHECK(((fn_NoArgHr)iv->lpVtbl[9])(imap) == Z_IXP_E_NOT_INIT);    // Disconnect
    CHECK(((fn_NoArgHr)iv->lpVtbl[10])(imap) == Z_IXP_E_NOT_INIT);   // DropConnection
    CHECK(((fn_NoArgHr)iv->lpVtbl[46])(imap) == Z_E_UNEXPECTED);     // SetWindow
    CHECK(((fn_NoArgHr)iv->lpVtbl[47])(imap) == Z_E_UNEXPECTED);     // ResetWindow

    // Callback negative checks: null, self, non-executable bogus vtable, unreadable path, mid-AddRef tamper.
    CHECK(((fn_InitNew)iv->lpVtbl[12])(imap, NULL, NULL) == Z_E_INVALIDARG);
    CHECK(((fn_InitNew)iv->lpVtbl[12])(imap, NULL, imap) == Z_E_INVALIDARG);
    {
        void *bogus_vtbl[4] = {
            (void *)(uintptr_t)0x1000u,
            (void *)(uintptr_t)0x1000u,
            (void *)(uintptr_t)0x1000u,
            (void *)(uintptr_t)0x1000u,
        };
        ComIface bogus_cb = { bogus_vtbl };
        CHECK(((fn_InitNew)iv->lpVtbl[12])(imap, NULL, &bogus_cb) == Z_E_POINTER);
    }
    GuestCallback cb1, cb2, cb_bad;
    init_guest_cb(&cb1);
    init_guest_cb(&cb2);
    init_guest_cb(&cb_bad);
    CHECK(((fn_InitNew)iv->lpVtbl[12])(imap, (const char *)guard_page, &cb1) == Z_E_POINTER);
    cb_bad.tamper_vtbl_on_addref = 1;
    CHECK(((fn_InitNew)iv->lpVtbl[12])(imap, NULL, &cb_bad) == Z_E_POINTER);
    cb_bad.lpVtbl = g_guest_cb_vtbl;

    // Stateful InitNew / reentrant SetDefaultCBHandler / InitNewW / HandsOffCallback.
    CHECK(((fn_InitNew)iv->lpVtbl[12])(imap, "local_imap.log", &cb1) == Z_S_OK);
    CHECK(cb1.addref_calls == 1 && cb1.refs == 2);
    CHECK(((fn_NoArgHr)iv->lpVtbl[9])(imap) == Z_IXP_E_NOT_CONNECTED);
    CHECK(((fn_NoArgHr)iv->lpVtbl[10])(imap) == Z_S_OK);
    CHECK(((fn_NoArgHr)iv->lpVtbl[46])(imap) == Z_E_NOTIMPL);
    CHECK(((fn_NoArgHr)iv->lpVtbl[47])(imap) == Z_S_OK);
    {
        uint8_t srv_ok[Z_INETSERVER_SIZE];
        memset(srv_ok, 0, sizeof(srv_ok));
        CHECK(((fn_Connect)iv->lpVtbl[7])(imap, srv_ok, 0, 0) == Z_IXP_E_FAILED_TO_CONNECT);
    }

    cb2.reenter_imap_handsoff = imap;
    CHECK(((fn_SetDefaultCb)iv->lpVtbl[39])(imap, &cb2) == Z_S_OK);
    CHECK(cb1.release_calls == 1 && cb1.refs == 1);
    CHECK(cb2.addref_calls == 1 && cb2.refs == 2);
    CHECK(((fn_InitNewW)iv->lpVtbl[50])(imap, L"local_imap_w.log", &cb1) == Z_S_OK);
    CHECK(cb2.release_calls == 1 && cb2.refs == 1);
    CHECK(cb1.addref_calls == 2 && cb1.refs == 2);
    CHECK(((fn_NoArgHr)iv->lpVtbl[8])(imap) == Z_S_OK);
    CHECK(cb1.release_calls == 2 && cb1.refs == 1);
    CHECK(((fn_NoArgHr)iv->lpVtbl[8])(imap) == Z_S_FALSE);

    // NewIRangeList (slot 13) produces a genuine IRangeList COM object.
    {
        void *rl = NULL;
        CHECK(((fn_NewIRangeList)iv->lpVtbl[13])(imap, NULL) == Z_E_INVALIDARG);
        CHECK(((fn_NewIRangeList)iv->lpVtbl[13])(imap, (void **)(guard_page - 4)) == Z_E_POINTER);
        CHECK(((fn_NewIRangeList)iv->lpVtbl[13])(imap, &rl) == Z_S_OK && rl != NULL);
        ComIface *rlv = (ComIface *)rl;
        void *rl_qi = NULL;
        CHECK(((fn_QI)rlv->lpVtbl[0])(rl, &Z_IID_IRangeList, &rl_qi) == Z_S_OK && rl_qi == rl);
        CHECK(((fn_Release)rlv->lpVtbl[2])(rl_qi) == 1u);
        CHECK(((fn_RL_AddRange)rlv->lpVtbl[9])(rl, 10u, 20u) == Z_S_OK);
        CHECK(((fn_RL_IsInRange)rlv->lpVtbl[4])(rl, 15u) == Z_S_OK);
        CHECK(((fn_RL_IsInRange)rlv->lpVtbl[4])(rl, 25u) == Z_S_FALSE);
        ULONG mn = 0, mx = 0;
        CHECK(((fn_RL_OutUlong)rlv->lpVtbl[5])(rl, &mn) == Z_S_OK && mn == 10u);
        CHECK(((fn_RL_OutUlong)rlv->lpVtbl[6])(rl, &mx) == Z_S_OK && mx == 20u);
        CHECK(((fn_Release)rlv->lpVtbl[2])(rl) == 0u);
    }

    // Capability (slot 14) & disconnected IMAP network commands (slots 15..=31, 40).
    {
        DWORD cap = 0xDEADBEEFu;
        CHECK(((fn_Capability)iv->lpVtbl[14])(imap, &cap) == Z_IMAP_E_NOT_CONNECTED);
        CHECK(cap == 0u);
        for (int slot = 15; slot <= 31; slot++) {
            CHECK(((fn_ImapCmd4)iv->lpVtbl[slot])(imap, 0, 0, NULL, "INBOX") == Z_IMAP_E_NOT_CONNECTED);
        }
        CHECK(((fn_ImapCmd4)iv->lpVtbl[40])(imap, 0, 0, NULL, "INBOX") == Z_IMAP_E_NOT_CONNECTED);
    }

    // Stateful MsgSeqNumToUID table (slots 32..=38).
    {
        CHECK(((fn_ResizeSeq)iv->lpVtbl[32])(imap, 4u) == Z_S_OK);
        CHECK(((fn_UpdateSeq)iv->lpVtbl[33])(imap, 0u, 100u) == Z_E_INVALIDARG);
        CHECK(((fn_UpdateSeq)iv->lpVtbl[33])(imap, 1u, 0u) == Z_E_INVALIDARG);
        CHECK(((fn_UpdateSeq)iv->lpVtbl[33])(imap, 1u, 101u) == Z_S_OK);
        CHECK(((fn_UpdateSeq)iv->lpVtbl[33])(imap, 3u, 303u) == Z_S_OK);

        DWORD highest = 0u;
        CHECK(((fn_GetHighest)iv->lpVtbl[37])(imap, &highest) == Z_S_OK && highest == 3u);

        DWORD uid = 99u;
        CHECK(((fn_SeqToUid)iv->lpVtbl[35])(imap, 1u, &uid) == Z_S_OK && uid == 101u);
        CHECK(((fn_SeqToUid)iv->lpVtbl[35])(imap, 2u, &uid) == Z_OLE_E_BLANK && uid == 0u);
        CHECK(((fn_SeqToUid)iv->lpVtbl[35])(imap, 4u, &uid) == Z_E_FAIL && uid == 0u);

        DWORD *arr = NULL;
        DWORD count = 0u;
        CHECK(((fn_GetSeqArray)iv->lpVtbl[36])(imap, &arr, &count) == Z_S_OK);
        CHECK(count == 3u && arr != NULL);
        CHECK(arr[0] == 101u && arr[1] == 0u && arr[2] == 303u);
        pCoTaskMemFree(arr);

        CHECK(((fn_RemoveSeq)iv->lpVtbl[34])(imap, 2u) == Z_S_OK);
        CHECK(((fn_GetHighest)iv->lpVtbl[37])(imap, &highest) == Z_S_OK && highest == 2u);
        CHECK(((fn_SeqToUid)iv->lpVtbl[35])(imap, 2u, &uid) == Z_S_OK && uid == 303u);
        CHECK(((fn_RemoveSeq)iv->lpVtbl[34])(imap, 5u) == Z_E_FAIL);
        CHECK(((fn_NoArgHr)iv->lpVtbl[38])(imap) == Z_S_OK);
        CHECK(((fn_GetHighest)iv->lpVtbl[37])(imap, &highest) == Z_S_OK && highest == 0u);
    }

    // Modified UTF-7 codecs (slots 41, 42, 43, 48, 49) + slots 44 & 45.
    {
        static const WCHAR sample_w[] = {
            '~', 'p', 'e', 't', 'e', 'r', '/', 'm', 'a', 'i', 'l', '/',
            0x65E5, 0x672C, 0x8A9E, '/', 0x53F0, 0x5317, ' ', '&', ' ', 'C', 'o', 0
        };
        const char *expected_utf7 = "~peter/mail/&ZeVnLIqe-/&U,BTFw- &- Co";
        char *enc = NULL;
        CHECK(((fn_UnicodeToUtf7)iv->lpVtbl[48])(imap, sample_w, &enc) == Z_S_OK && enc != NULL);
        CHECK(strcmp(enc, expected_utf7) == 0);

        WCHAR *dec = NULL;
        CHECK(((fn_Utf7ToUnicode)iv->lpVtbl[49])(imap, enc, &dec) == Z_S_OK && dec != NULL);
        CHECK(wcscmp(dec, sample_w) == 0);
        pCoTaskMemFree(dec);
        pCoTaskMemFree(enc);

        // MailboxToUTF7 / UTF7ToMailbox with UTF-8 (65001) and UTF-16LE (1200).
        char *mb_enc = NULL;
        CHECK(((fn_MailboxToUtf7)iv->lpVtbl[42])(imap, "Caf\xC3\xA9&1", &mb_enc, 65001u, 0u) == Z_S_OK);
        CHECK(mb_enc != NULL && strcmp(mb_enc, "Caf&AOk-&-1") == 0);
        void *mb_dec = NULL;
        CHECK(((fn_Utf7ToMailbox)iv->lpVtbl[43])(imap, mb_enc, &mb_dec, 65001u, 0u) == Z_S_OK);
        CHECK(mb_dec != NULL && strcmp((const char *)mb_dec, "Caf\xC3\xA9&1") == 0);
        pCoTaskMemFree(mb_dec);
        pCoTaskMemFree(mb_enc);

        // UTF-16LE codepage 1200 via MailboxToUTF7 / UTF7ToMailbox.
        char *w_enc = NULL;
        CHECK(((fn_MailboxToUtf7)iv->lpVtbl[42])(imap, sample_w, &w_enc, 1200u, 0u) == Z_S_OK);
        CHECK(w_enc != NULL && strcmp(w_enc, expected_utf7) == 0);
        void *w_dec = NULL;
        CHECK(((fn_Utf7ToMailbox)iv->lpVtbl[43])(imap, w_enc, &w_dec, 1200u, 0u) == Z_S_OK);
        CHECK(w_dec != NULL && wcscmp((const WCHAR *)w_dec, sample_w) == 0);
        pCoTaskMemFree(w_dec);
        pCoTaskMemFree(w_enc);

        // Malformed UTF-7 fails by default, falls back with IMAP_S_FALLBACK_UTF7 when flag 0x4 set.
        WCHAR *bad_dec = NULL;
        CHECK(((fn_Utf7ToUnicode)iv->lpVtbl[49])(imap, "Bad&***", &bad_dec) == Z_E_FAIL);
        CHECK(bad_dec == NULL);
        CHECK(((fn_SetFlags)iv->lpVtbl[41])(imap, 0x4u, 65001u) == Z_S_OK);
        CHECK(((fn_Utf7ToUnicode)iv->lpVtbl[49])(imap, "Bad&***", &bad_dec) == Z_IMAP_S_FALLBACK_UTF7);
        CHECK(bad_dec != NULL);
        pCoTaskMemFree(bad_dec);

        // Slot 44 = E_NOTIMPL; Slot 45 = S_OK.
        CHECK(((fn_NoArgHr)iv->lpVtbl[44])(imap) == Z_E_NOTIMPL);
        CHECK(((fn_SetOpt45)iv->lpVtbl[45])(imap, 77u) == Z_S_OK);
    }

    // Private COM header overlap & tamper resistance.
    {
        CHECK(((fn_GetStatus)iv->lpVtbl[11])(imap, (DWORD *)imap) == Z_E_POINTER);
        void **saved_vtbl = iv->lpVtbl;
        iv->lpVtbl = (void **)(uintptr_t)0xDEADBEEFu;
        DWORD st_dummy = 0u;
        CHECK(((fn_GetStatus)saved_vtbl[11])(imap, &st_dummy) == Z_E_INVALIDARG);
        CHECK(((fn_GetIXPType)saved_vtbl[4])(imap) == 0xFFFFFFFFu);
        iv->lpVtbl = saved_vtbl;
    }

    CHECK(((fn_Release)iv->lpVtbl[2])(imap) == 0u);
    CHECK(pDllCanUnloadNow() == Z_S_OK);

    // Verify CreateIMAPTransport alias produces a matching IMAP transport.
    {
        void *imap_alias = NULL;
        CHECK(pCreateIMAPTransport(&imap_alias) == Z_S_OK && imap_alias != NULL);
        ComIface *av = (ComIface *)imap_alias;
        CHECK(((fn_GetIXPType)av->lpVtbl[4])(imap_alias) == Z_IXP_IMAP);
        void *qi2 = NULL;
        CHECK(((fn_QI)av->lpVtbl[0])(imap_alias, &Z_IID_IIMAPTransport2, &qi2) == Z_S_OK);
        CHECK(((fn_Release)av->lpVtbl[2])(qi2) == 1u);
        CHECK(((fn_Release)av->lpVtbl[2])(imap_alias) == 0u);
    }

    // -----------------------------------------------------------------------
    // 3. NNTP transport (CreateNNTPTransport, 35 slots)
    // -----------------------------------------------------------------------
    void *nntp = NULL;
    CHECK(pCreateNNTPTransport(&nntp) == Z_S_OK && nntp != NULL);
    CHECK(pDllCanUnloadNow() == Z_S_FALSE);
    ComIface *nv = (ComIface *)nntp;
    CHECK(((fn_AddRef)nv->lpVtbl[1])(nntp) == 2u);
    CHECK(((fn_Release)nv->lpVtbl[2])(nntp) == 1u);

    const GUID *nntp_iids[5] = {
        &Z_IID_IUnknown,
        &Z_IID_IInternetTransport,
        &Z_IID_INNTPTransport,
        &Z_IID_INNTPTransport2,
        &Z_IID_INNTPTransport3,
    };
    for (int i = 0; i < 5; i++) {
        void *qi_out = NULL;
        CHECK(((fn_QI)nv->lpVtbl[0])(nntp, nntp_iids[i], &qi_out) == Z_S_OK);
        CHECK(qi_out == nntp);
        CHECK(((fn_Release)nv->lpVtbl[2])(qi_out) == 1u);
    }
    {
        void *bad_out = (void *)(uintptr_t)0x9999u;
        CHECK(((fn_QI)nv->lpVtbl[0])(nntp, &Z_IID_IIMAPTransport, &bad_out) == Z_E_NOINTERFACE);
        CHECK(bad_out == NULL);
    }

    CHECK(((fn_GetIXPType)nv->lpVtbl[4])(nntp) == Z_IXP_NNTP);
    {
        DWORD status = 0u;
        CHECK(((fn_GetStatus)nv->lpVtbl[11])(nntp, &status) == Z_S_OK && status == Z_IXP_DISCONNECTED);
    }
    CHECK(((fn_IsState)nv->lpVtbl[5])(nntp, Z_IXP_IS_CONNECTED) == Z_S_FALSE);
    CHECK(((fn_IsState)nv->lpVtbl[5])(nntp, Z_IXP_IS_BUSY) == Z_S_FALSE);
    CHECK(((fn_IsState)nv->lpVtbl[5])(nntp, Z_IXP_IS_READY) == Z_S_OK);
    CHECK(((fn_IsState)nv->lpVtbl[5])(nntp, Z_IXP_IS_AUTHENTICATED) == Z_S_FALSE);

    // Uninitialized NNTP checks.
    CHECK(((fn_NoArgHr)nv->lpVtbl[8])(nntp) == Z_S_FALSE);
    CHECK(((fn_NoArgHr)nv->lpVtbl[9])(nntp) == Z_IXP_E_NOT_INIT);
    CHECK(((fn_NoArgHr)nv->lpVtbl[10])(nntp) == Z_IXP_E_NOT_INIT);
    CHECK(((fn_NoArgHr)nv->lpVtbl[31])(nntp) == Z_E_UNEXPECTED);
    CHECK(((fn_NoArgHr)nv->lpVtbl[32])(nntp) == Z_E_UNEXPECTED);
    for (int slot = 13; slot <= 29; slot++) {
        CHECK(((fn_NoArgHr)nv->lpVtbl[slot])(nntp) == Z_IXP_E_NOT_INIT);
    }

    // InitNew (slot 12) & InitNewW (slot 34) + initialized disconnected state.
    GuestCallback ncb;
    init_guest_cb(&ncb);
    CHECK(((fn_InitNew)nv->lpVtbl[12])(nntp, NULL, NULL) == Z_E_INVALIDARG);
    CHECK(((fn_InitNew)nv->lpVtbl[12])(nntp, "nntp.log", &ncb) == Z_S_OK);
    CHECK(ncb.addref_calls == 1 && ncb.refs == 2);
    CHECK(((fn_NoArgHr)nv->lpVtbl[9])(nntp) == Z_IXP_E_NOT_CONNECTED);
    CHECK(((fn_NoArgHr)nv->lpVtbl[10])(nntp) == Z_S_OK);
    CHECK(((fn_NoArgHr)nv->lpVtbl[31])(nntp) == Z_E_NOTIMPL);
    CHECK(((fn_NoArgHr)nv->lpVtbl[32])(nntp) == Z_S_OK);
    for (int slot = 13; slot <= 29; slot++) {
        CHECK(((fn_NoArgHr)nv->lpVtbl[slot])(nntp) == Z_IXP_E_NOT_CONNECTED);
    }
    CHECK(((fn_InitNewW)nv->lpVtbl[34])(nntp, L"nntp_w.log", &ncb) == Z_S_OK);
    CHECK(ncb.addref_calls == 2 && ncb.release_calls == 1 && ncb.refs == 2);

    // ReleaseResponse (slot 30) and ReleaseResponse2 (slot 33).
    {
        uint8_t resp[Z_NNTPRESPONSE_SIZE];
        memset(resp, 0, sizeof(resp));
        CHECK(((fn_NntpReleaseResp)nv->lpVtbl[30])(nntp, NULL) == Z_E_INVALIDARG);
        CHECK(((fn_NntpReleaseResp)nv->lpVtbl[30])(nntp, guard_page - 0x40) == Z_E_POINTER);
        CHECK(((fn_NntpReleaseResp)nv->lpVtbl[30])(nntp, resp) == Z_S_FALSE);
        CHECK(((fn_NntpReleaseResp)nv->lpVtbl[33])(nntp, resp) == Z_S_FALSE);
        uint32_t f_done = 1u;
        memcpy(resp + 4, &f_done, sizeof(f_done));
        CHECK(((fn_NntpReleaseResp)nv->lpVtbl[30])(nntp, resp) == Z_S_OK);
        CHECK(((fn_NntpReleaseResp)nv->lpVtbl[33])(nntp, resp) == Z_S_OK);
        // Unowned non-null union pointer in state=12 (NS_ARTICLE) is refused cleanly.
        uint32_t st_art = 12u;
        uint64_t bogus_ptr = 0x12345678u;
        memcpy(resp + 0, &st_art, sizeof(st_art));
        memcpy(resp + 0x48, &bogus_ptr, sizeof(bogus_ptr));
        CHECK(((fn_NntpReleaseResp)nv->lpVtbl[30])(nntp, resp) == Z_E_INVALIDARG);
    }

    // Releasing NNTP transport releases its held guest callback cleanly.
    CHECK(((fn_Release)nv->lpVtbl[2])(nntp) == 0u);
    CHECK(ncb.release_calls == 2 && ncb.refs == 1);
    CHECK(pDllCanUnloadNow() == Z_S_OK);

    CHECK(VirtualFree(guard_pair, 0, MEM_RELEASE) == TRUE);
    CHECK(FreeLibrary(h_ole) == TRUE);
    CHECK(FreeLibrary(h_inet) == TRUE);

    puts("PASS zero_transports326");
    return 0;
}
