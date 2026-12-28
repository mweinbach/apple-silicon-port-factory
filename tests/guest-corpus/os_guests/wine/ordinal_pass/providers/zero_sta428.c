// Dynamic Win64 guest test for combase.dll!InternalSTAInvoke in an initialized
// Classic STA with guest nonthrowing IRpcStubBuffer and private
// IInternalChannelBuffer objects.
//
// Retail Win64 PE + PDB evidence (identical across Win10 10240 ord #417 RVA
// 0x152ea0, Win11 22621 ord #517 RVA 0x1b1fe0, Win11 26100 ord #518 RVA
// 0x192270; corroborated against 3 delay-load callers in retail ole32.dll):
// - Export thunk moves arg7 (pdwFault at [rsp+0x38]) into arg5 ([rsp+0x28]),
//   ignoring caller args 5 and 6, and tail-jumps to DDEInvokeInApartment:
//     HRESULT WINAPI InternalSTAInvoke(
//         RPCOLEMESSAGE          *pMsg,        // rcx
//         DWORD                   CallCat,     // edx (1=SYNC, 2=ASYNC, 3=INPUTSYNC)
//         IRpcStubBuffer         *pStub,       // r8  (slot 5 / +0x28 = Invoke)
//         IInternalChannelBuffer *pChnl,       // r9  (slot 6 / +0x30 = GetDestCtx,
//                                              //      slot 20 / +0xa0 = GetBuffer2)
//         void                   *pIPIDEntry,  // [rsp+0x28], ignored
//         void                   *pv,          // [rsp+0x30], ignored
//         DWORD                  *pdwFault     // [rsp+0x38]
//     );
// - DDEInvokeInApartment zeroes *pdwFault, reads iid = *(GUID*)((BYTE*)pMsg->reserved2[1] + 4)
//   and wMethod = (WORD)(pMsg->iMethod & 0x7fff), and calls
//   ClassicSTAThreadHandleIncomingCall(&iid, wMethod, CallCat, NULL).
// - System IIDs (IRundown, IRemUnknown, IRemUnknown2, IRemUnknown3) and threads
//   with no STA IMessageFilter return S_OK without calling HandleInComingCall.
// - Otherwise IMessageFilter::HandleInComingCall (slot 3, +0x18) is called with
//   lpInterfaceInfo == NULL, dwCallType (TOPLEVEL=1, NESTED=2, ASYNC=3,
//   TOPLEVEL_CALLPENDING=4, ASYNC_CALLPENDING=5), dwTickCount (elapsed modal-loop
//   ms for NESTED, 0 otherwise), and htaskCaller (0 when unset).
// - Filter decision mapping: 0 -> S_OK; CallCat in {2, 3} -> S_OK; else
//   1 -> RPC_E_CALL_REJECTED (0x80010001), 2 -> RPC_E_SERVERCALL_RETRYLATER
//   (0x8001010a), other -> 0x8001ffff.
// - If S_OK: dispatches pStub->Invoke(pMsg, pChnl) and returns its HRESULT
//   directly without entering the retry response path.
// - If non-zero and IsRetryResult(hr) ({0x80010001, 0x8001010a, 0x8001ffff,
//   0x8001fffd}): MakeClassicRetryResponseMessage calls pChnl->GetDestCtx(&ctx,
//   NULL) (slot 6), saves old_buf = pMsg->Buffer, calls pChnl->GetBuffer2(pMsg,
//   &iid) (slot 20), copies pMsg->cbBuffer bytes from old_buf to pMsg->Buffer,
//   and returns GetBuffer2's HR if < 0 else the original retry HR.
// - Nonthrowing guest scope: no SEH faults are raised by guest stubs/callbacks.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE 0x4000u

#define TEST_COINIT_MULTITHREADED     0x0u
#define TEST_COINIT_APARTMENTTHREADED 0x2u
#define TEST_COWAIT_DISPATCH_WIN_MSGS 0x10u

#define CALLCAT_SYNCHRONOUS 1u
#define CALLCAT_ASYNC       2u
#define CALLCAT_INPUTSYNC   3u

#define CALLTYPE_TOPLEVEL             1u
#define CALLTYPE_NESTED               2u
#define CALLTYPE_ASYNC                3u
#define CALLTYPE_TOPLEVEL_CALLPENDING 4u
#define CALLTYPE_ASYNC_CALLPENDING    5u

#define SERVERCALL_ISHANDLED  0u
#define SERVERCALL_REJECTED   1u
#define SERVERCALL_RETRYLATER 2u

#define PENDINGMSG_WAITDEFPROCESS 2u

#define HR_RPC_E_CALL_REJECTED         ((HRESULT)0x80010001L)
#define HR_RPC_E_SERVERCALL_RETRYLATER ((HRESULT)0x8001010AL)
#define HR_RPC_E_UNEXPECTED            ((HRESULT)0x8001FFFFL)
#define HR_E_ACCESSDENIED              ((HRESULT)0x80070005L)
#define HR_E_OUTOFMEMORY               ((HRESULT)0x8007000EL)
#define HR_CUSTOM_OK                   ((HRESULT)0x00040428L)
#define HR_CUSTOM_ERR                  ((HRESULT)0x80040428L)

#define MSG_MODAL_INVOKE (WM_USER + 0x28u)

typedef struct {
    uint32_t Data1;
    uint16_t Data2;
    uint16_t Data3;
    uint8_t  Data4[8];
} TestGuid;

typedef struct {
    void  *reserved1;
    DWORD  dataRepresentation;
    DWORD  _pad0;
    void  *Buffer;
    ULONG  cbBuffer;
    ULONG  iMethod;
    void  *reserved2[5];
    ULONG  rpcFlags;
    ULONG  _pad1;
} TestRpcOleMessage;

typedef struct {
    uint32_t Length;
    TestGuid InterfaceId;
    uint16_t MajorVersion;
    uint16_t MinorVersion;
    TestGuid TransferSyntax;
    uint16_t TsMajor;
    uint16_t TsMinor;
    uint32_t _pad0;
    void    *DispatchTable;
    uint32_t RpcProtseqEndpointCount;
    uint32_t _pad1;
    void    *RpcProtseqEndpoint;
    void    *DefaultManagerEpv;
    void    *InterpreterInfo;
    uint32_t Flags;
    uint32_t _pad2;
} TestRpcServerInterface;

_Static_assert(sizeof(TestGuid) == 16, "Win64 GUID size");
_Static_assert(sizeof(TestRpcOleMessage) == 0x50, "Win64 RPCOLEMESSAGE size");
_Static_assert(offsetof(TestRpcOleMessage, Buffer) == 0x10, "RPCOLEMESSAGE.Buffer");
_Static_assert(offsetof(TestRpcOleMessage, cbBuffer) == 0x18, "RPCOLEMESSAGE.cbBuffer");
_Static_assert(offsetof(TestRpcOleMessage, iMethod) == 0x1c, "RPCOLEMESSAGE.iMethod");
_Static_assert(offsetof(TestRpcOleMessage, reserved2) == 0x20, "RPCOLEMESSAGE.reserved2");
_Static_assert(offsetof(TestRpcOleMessage, rpcFlags) == 0x48, "RPCOLEMESSAGE.rpcFlags");
_Static_assert(sizeof(TestRpcServerInterface) == 0x60, "RPC_SERVER_INTERFACE size");
_Static_assert(offsetof(TestRpcServerInterface, InterfaceId) == 0x04, "RPC_SERVER_INTERFACE.InterfaceId");

// Retail combase.dll system IIDs bypassed by ClassicSTAThreadHandleIncomingCall.
static const TestGuid IID_IRUNDOWN = {
    0x00000134u, 0x0000u, 0x0000u, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const TestGuid IID_IREMUNKNOWN = {
    0x00000131u, 0x0000u, 0x0000u, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const TestGuid IID_IREMUNKNOWN2 = {
    0x00000143u, 0x0000u, 0x0000u, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const TestGuid IID_IREMUNKNOWN3 = {
    0xe1ac57d7u, 0x2eebu, 0x4553u, { 0xb9, 0x80, 0xf8, 0x0c, 0x69, 0xa9, 0xe0, 0xf7 }
};
static const TestGuid IID_CUSTOM = {
    0x42801122u, 0x3344u, 0x5566u, { 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee }
};
static const TestGuid IID_CUSTOM2 = {
    0x4280aabbu, 0xccddu, 0xeeffu, { 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80 }
};

typedef HRESULT (WINAPI *PFN_CoInitializeEx)(void *, DWORD);
typedef void    (WINAPI *PFN_CoUninitialize)(void);
typedef HRESULT (WINAPI *PFN_CoWaitForMultipleHandles)(DWORD, DWORD, ULONG, HANDLE *, DWORD *);
typedef HRESULT (WINAPI *PFN_CoRegisterMessageFilter)(void *, void **);
typedef HRESULT (WINAPI *PFN_InternalSTAInvoke)(
    TestRpcOleMessage *pMsg,
    DWORD CallCat,
    void *pStub,
    void *pChnl,
    void *pIPIDEntry,
    void *pv,
    DWORD *pdwFault
);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *PFN_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

static PFN_CoInitializeEx          g_co_init = NULL;
static PFN_CoUninitialize          g_co_uninit = NULL;
static PFN_CoWaitForMultipleHandles g_co_wait = NULL;
static PFN_CoRegisterMessageFilter g_co_reg_filter = NULL;
static PFN_InternalSTAInvoke       g_sta_invoke = NULL;

static PFN_RegisterClassExW        g_reg_class = NULL;
static PFN_UnregisterClassW        g_unreg_class = NULL;
static PFN_CreateWindowExW         g_create_win = NULL;
static PFN_DestroyWindow           g_destroy_win = NULL;
static PFN_PostMessageW            g_post_msg = NULL;
static PFN_DefWindowProcW          g_def_wndproc = NULL;

static void init_server_if(TestRpcServerInterface *sif, const TestGuid *iid) {
    memset(sif, 0, sizeof(*sif));
    sif->Length = (uint32_t)sizeof(*sif);
    sif->InterfaceId = *iid;
}

static void init_msg(
    TestRpcOleMessage *msg,
    TestRpcServerInterface *sif,
    void *buf,
    ULONG cb,
    ULONG imethod,
    ULONG rpc_flags
) {
    memset(msg, 0, sizeof(*msg));
    msg->dataRepresentation = 0x00000010u; // NDR little-endian
    msg->Buffer = buf;
    msg->cbBuffer = cb;
    msg->iMethod = imethod;
    msg->reserved2[1] = sif;
    msg->rpcFlags = rpc_flags;
}

// =============================================================================
// Guest nonthrowing IRpcStubBuffer (slot 5 / +0x28 = Invoke)
// =============================================================================
typedef struct TestStub TestStub;
typedef struct TestChannel TestChannel;
typedef struct TestFilter TestFilter;

struct TestStub {
    void   **vtbl;
    LONG     refs;
    ULONG    invoke_calls;
    ULONG    unexpected_calls;
    void    *last_this;
    void    *last_msg;
    void    *last_chnl;
    ULONG    last_imethod;
    ULONG    last_rpc_flags;
    ULONG    last_cb;
    void    *last_buf;
    HRESULT  return_hr;
    int      mutate_payload;
    int      nested_mode; // 0=none, 1=depth chain, 2=inner retry, 3=CoUninitialize
    int      nested_depth;
    int      nested_max_depth;
    int      nested_failed;
    HRESULT  nested_inner_hr;
    DWORD    nested_inner_fault;
    TestChannel *nested_chnl;
    TestRpcServerInterface *nested_sif;
    BYTE    *nested_orig_buf;
    BYTE    *nested_retry_buf;
    ULONG    nested_cb;
};

static HRESULT WINAPI stub_qi(TestStub *self, const void *riid, void **ppv) {
    (void)self;
    (void)riid;
    if (ppv) *ppv = NULL;
    return E_NOINTERFACE;
}

static ULONG WINAPI stub_addref(TestStub *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI stub_release(TestStub *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI stub_unexpected(TestStub *self) {
    ++self->unexpected_calls;
    return E_NOTIMPL;
}

static HRESULT WINAPI stub_invoke(TestStub *self, TestRpcOleMessage *pMsg, void *pChnl) {
    ++self->invoke_calls;
    self->last_this = self;
    self->last_msg = pMsg;
    self->last_chnl = pChnl;

    TestRpcOleMessage local;
    memset(&local, 0, sizeof(local));
    if (pMsg != NULL) {
        memcpy(&local, pMsg, sizeof(local));
        self->last_imethod = local.iMethod;
        self->last_rpc_flags = local.rpcFlags;
        self->last_cb = local.cbBuffer;
        self->last_buf = local.Buffer;
        if (self->mutate_payload && local.Buffer != NULL && local.cbBuffer >= 4u) {
            BYTE *b = (BYTE *)local.Buffer;
            b[0] ^= 0x5Au;
            b[1] ^= 0xA5u;
            b[2] ^= 0x3Cu;
            b[3] ^= 0xC3u;
        }
    }

    if (self->nested_mode == 1) {
        int cur = self->nested_depth;
        if (cur < self->nested_max_depth) {
            self->nested_depth = cur + 1;
            BYTE inner_payload[8];
            for (size_t i = 0; i < sizeof(inner_payload); ++i) {
                inner_payload[i] = (BYTE)(0x40u + (cur * 16) + (int)i);
            }
            TestRpcOleMessage inner_msg;
            init_msg(&inner_msg, self->nested_sif, inner_payload,
                     (ULONG)sizeof(inner_payload), 0x10u + (ULONG)cur, 0x200u + (ULONG)cur);
            DWORD inner_fault = 0xBEEF0000u | (DWORD)cur;
            HRESULT hr = g_sta_invoke(
                &inner_msg, CALLCAT_SYNCHRONOUS, self, pChnl, NULL, NULL, &inner_fault
            );
            HRESULT expected_inner = (HRESULT)(0x00040100L + (cur + 1));
            if (hr != expected_inner || inner_fault != 0u) {
                self->nested_failed = 1;
            }
            if (inner_payload[0] != (BYTE)((0x40u + (cur * 16)) ^ 0x5Au)) {
                self->nested_failed = 2;
            }
            self->nested_depth = cur;
        }
        return (HRESULT)(0x00040100L + cur);
    }

    if (self->nested_mode == 2) {
        self->nested_mode = 0; // run once
        TestRpcOleMessage inner_msg;
        init_msg(&inner_msg, self->nested_sif, self->nested_orig_buf,
                 self->nested_cb, 7u, 0x77u);
        self->nested_inner_fault = 0xCAFE4280u;
        self->nested_inner_hr = g_sta_invoke(
            &inner_msg, CALLCAT_SYNCHRONOUS, self, self->nested_chnl,
            NULL, NULL, &self->nested_inner_fault
        );
        if (inner_msg.Buffer != self->nested_retry_buf) {
            self->nested_failed = 3;
        }
        return self->return_hr;
    }

    if (self->nested_mode == 3) {
        self->nested_mode = 0;
        g_co_uninit();
        return self->return_hr;
    }

    return self->return_hr;
}

static void *g_stub_vtbl[10] = {
    (void *)stub_qi,
    (void *)stub_addref,
    (void *)stub_release,
    (void *)stub_unexpected, // slot 3: Connect
    (void *)stub_unexpected, // slot 4: Disconnect
    (void *)stub_invoke,     // slot 5 (+0x28): Invoke
    (void *)stub_unexpected, // slot 6: IsIIDSupported
    (void *)stub_unexpected, // slot 7: CountRefs
    (void *)stub_unexpected, // slot 8: DebugServerQueryInterface
    (void *)stub_unexpected, // slot 9: DebugServerRelease
};

static void reset_stub(TestStub *s, HRESULT hr) {
    memset(s, 0, sizeof(*s));
    s->vtbl = g_stub_vtbl;
    s->refs = 1;
    s->return_hr = hr;
}

// =============================================================================
// Guest private IInternalChannelBuffer (slot 6 = GetDestCtx, slot 20 = GetBuffer2)
// =============================================================================
struct TestChannel {
    void    **vtbl;
    LONG      refs;
    ULONG     get_dest_ctx_calls;
    ULONG     get_buffer2_calls;
    ULONG     unexpected_calls;
    void     *last_dest_this;
    int       saw_nonnull_pdw;
    int       saw_null_ppv;
    DWORD     dest_ctx_value;
    HRESULT   dest_ctx_hr;
    void     *last_buf2_this;
    void     *last_buf2_msg;
    TestGuid  saw_iid;
    int       saw_nonnull_iid;
    void     *saw_old_buf;
    ULONG     saw_old_cb;
    void     *next_buf;
    int       replace_buf_enabled;
    HRESULT   get_buffer2_hr;
    int       reenter_mode; // 0=none, 1=call InternalSTAInvoke(IID_IREMUNKNOWN)
    TestStub *reenter_stub;
    TestRpcServerInterface *reenter_sif;
    HRESULT   reenter_hr;
    DWORD     reenter_fault;
};

static HRESULT WINAPI chnl_qi(TestChannel *self, const void *riid, void **ppv) {
    (void)self;
    (void)riid;
    if (ppv) *ppv = NULL;
    return E_NOINTERFACE;
}

static ULONG WINAPI chnl_addref(TestChannel *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI chnl_release(TestChannel *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI chnl_unexpected(TestChannel *self) {
    ++self->unexpected_calls;
    return E_NOTIMPL;
}

static HRESULT WINAPI chnl_get_dest_ctx(
    TestChannel *self,
    DWORD *pdwDestContext,
    void **ppvDestContext
) {
    ++self->get_dest_ctx_calls;
    self->last_dest_this = self;
    self->saw_nonnull_pdw = (pdwDestContext != NULL);
    self->saw_null_ppv = (ppvDestContext == NULL);
    if (pdwDestContext != NULL) {
        *pdwDestContext = self->dest_ctx_value;
    }
    if (ppvDestContext != NULL) {
        *ppvDestContext = NULL;
    }
    return self->dest_ctx_hr;
}

static HRESULT WINAPI chnl_get_buffer2(
    TestChannel *self,
    TestRpcOleMessage *pMsg,
    const TestGuid *riid
) {
    ++self->get_buffer2_calls;
    self->last_buf2_this = self;
    self->last_buf2_msg = pMsg;
    if (riid != NULL) {
        self->saw_nonnull_iid = 1;
        memcpy(&self->saw_iid, riid, sizeof(TestGuid));
    } else {
        self->saw_nonnull_iid = 0;
        memset(&self->saw_iid, 0, sizeof(TestGuid));
    }
    if (pMsg != NULL) {
        TestRpcOleMessage local;
        memcpy(&local, pMsg, sizeof(local));
        self->saw_old_buf = local.Buffer;
        self->saw_old_cb = local.cbBuffer;
        if (self->get_buffer2_hr >= 0 && self->replace_buf_enabled) {
            local.Buffer = self->next_buf;
            memcpy(pMsg, &local, sizeof(local));
        }
    }
    if (self->reenter_mode == 1) {
        self->reenter_mode = 0;
        BYTE re_payload[4] = { 0x11, 0x22, 0x33, 0x44 };
        TestRpcOleMessage re_msg;
        init_msg(&re_msg, self->reenter_sif, re_payload, 4u, 3u, 0u);
        self->reenter_fault = 0x55AA55AAu;
        self->reenter_hr = g_sta_invoke(
            &re_msg, CALLCAT_SYNCHRONOUS, self->reenter_stub, self,
            NULL, NULL, &self->reenter_fault
        );
    }
    return self->get_buffer2_hr;
}

static void *g_chnl_vtbl[24] = {
    (void *)chnl_qi,           // 0
    (void *)chnl_addref,       // 1
    (void *)chnl_release,      // 2
    (void *)chnl_unexpected,   // 3: GetBuffer (must NOT be called!)
    (void *)chnl_unexpected,   // 4: SendReceive
    (void *)chnl_unexpected,   // 5: FreeBuffer
    (void *)chnl_get_dest_ctx, // 6 (+0x30): GetDestCtx
    (void *)chnl_unexpected,   // 7: IsConnected
    (void *)chnl_unexpected,   // 8: GetProtocolVersion
    (void *)chnl_unexpected,   // 9
    (void *)chnl_unexpected,   // 10
    (void *)chnl_unexpected,   // 11
    (void *)chnl_unexpected,   // 12
    (void *)chnl_unexpected,   // 13
    (void *)chnl_unexpected,   // 14
    (void *)chnl_unexpected,   // 15
    (void *)chnl_unexpected,   // 16
    (void *)chnl_unexpected,   // 17
    (void *)chnl_unexpected,   // 18
    (void *)chnl_unexpected,   // 19
    (void *)chnl_get_buffer2,  // 20 (+0xa0): GetBuffer2
    (void *)chnl_unexpected,   // 21
    (void *)chnl_unexpected,   // 22
    (void *)chnl_unexpected,   // 23
};

static void reset_channel(TestChannel *c, void *next_buf, HRESULT buf2_hr) {
    memset(c, 0, sizeof(*c));
    c->vtbl = g_chnl_vtbl;
    c->refs = 1;
    c->dest_ctx_value = 0u; // MSHCTX_LOCAL
    c->dest_ctx_hr = S_OK;
    c->next_buf = next_buf;
    c->replace_buf_enabled = 1;
    c->get_buffer2_hr = buf2_hr;
}

// =============================================================================
// Guest IMessageFilter (slot 3 = HandleInComingCall, slot 5 = MessagePending)
// =============================================================================
struct TestFilter {
    void       **vtbl;
    LONG         refs;
    ULONG        handle_calls;
    ULONG        retry_rejected_calls;
    ULONG        pending_calls;
    void        *last_this;
    DWORD        last_call_type;
    void        *last_htask;
    DWORD        last_tick_count;
    void        *last_iface_info;
    DWORD        decision;
    int          action; // 0=none, 1=revoke self, 2=replace with alt, 3=reenter STAInvoke
    TestFilter  *alt_filter;
    HRESULT      action_hr;
    TestStub    *reenter_stub;
    TestChannel *reenter_chnl;
    TestRpcServerInterface *reenter_sif;
    DWORD        reenter_fault;
};

static HRESULT WINAPI filter_qi(TestFilter *self, const void *riid, void **ppv) {
    (void)self;
    (void)riid;
    if (ppv) *ppv = NULL;
    return E_NOINTERFACE;
}

static ULONG WINAPI filter_addref(TestFilter *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI filter_release(TestFilter *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static DWORD WINAPI filter_handle_incoming(
    TestFilter *self,
    DWORD dwCallType,
    void *htaskCaller,
    DWORD dwTickCount,
    void *lpInterfaceInfo
) {
    ++self->handle_calls;
    self->last_this = self;
    self->last_call_type = dwCallType;
    self->last_htask = htaskCaller;
    self->last_tick_count = dwTickCount;
    self->last_iface_info = lpInterfaceInfo;

    if (self->action == 1) {
        self->action = 0;
        self->action_hr = g_co_reg_filter(NULL, NULL);
    } else if (self->action == 2) {
        self->action = 0;
        void *prev = NULL;
        self->action_hr = g_co_reg_filter(self->alt_filter, &prev);
        if (prev != NULL) {
            filter_release((TestFilter *)prev);
        }
    } else if (self->action == 3) {
        self->action = 0;
        BYTE re_buf[8] = { 1, 2, 3, 4, 5, 6, 7, 8 };
        TestRpcOleMessage re_msg;
        init_msg(&re_msg, self->reenter_sif, re_buf, 8u, 4u, 0u);
        self->reenter_fault = 0x12345678u;
        self->action_hr = g_sta_invoke(
            &re_msg, CALLCAT_SYNCHRONOUS, self->reenter_stub, self->reenter_chnl,
            NULL, NULL, &self->reenter_fault
        );
    }

    return self->decision;
}

static DWORD WINAPI filter_retry_rejected(
    TestFilter *self,
    void *htaskCallee,
    DWORD dwTickCount,
    DWORD dwRejectType
) {
    (void)htaskCallee;
    (void)dwTickCount;
    (void)dwRejectType;
    ++self->retry_rejected_calls;
    return 0u;
}

static DWORD WINAPI filter_message_pending(
    TestFilter *self,
    void *htaskCallee,
    DWORD dwTickCount,
    DWORD dwPendingType
) {
    (void)htaskCallee;
    (void)dwTickCount;
    (void)dwPendingType;
    ++self->pending_calls;
    return PENDINGMSG_WAITDEFPROCESS;
}

static void *g_filter_vtbl[6] = {
    (void *)filter_qi,
    (void *)filter_addref,
    (void *)filter_release,
    (void *)filter_handle_incoming,
    (void *)filter_retry_rejected,
    (void *)filter_message_pending,
};

static void reset_filter(TestFilter *f, DWORD decision) {
    memset(f, 0, sizeof(*f));
    f->vtbl = g_filter_vtbl;
    f->refs = 1;
    f->decision = decision;
}

// =============================================================================
// Section 4 modal-loop window state
// =============================================================================
typedef struct {
    HANDLE                  wait_event;
    TestFilter             *filter;
    TestRpcServerInterface *sif;
    int                     ran;
    int                     failed_step;
    DWORD                   nested_sync_calltype;
    DWORD                   nested_sync_ticks;
    void                   *nested_sync_iface;
    void                   *nested_sync_htask;
    DWORD                   nested_rej_calltype;
    DWORD                   nested_rej_ticks;
    DWORD                   nested_async_calltype;
    DWORD                   nested_async_ticks;
    DWORD                   nested_input_calltype;
    DWORD                   nested_input_ticks;
} ModalTestCtx;

static ModalTestCtx g_modal_ctx;

static LRESULT CALLBACK modal_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg != MSG_MODAL_INVOKE) {
        return g_def_wndproc(hwnd, msg, wp, lp);
    }
    ModalTestCtx *ctx = &g_modal_ctx;
    ctx->ran = 1;
    ctx->failed_step = 0;

    // Ensure CCliModalLoop::GetElapsedTime() > 0 before nested synchronous calls.
    Sleep(25);

    BYTE orig_payload[23];
    BYTE retry_storage[31];
    for (size_t i = 0; i < sizeof(orig_payload); ++i) {
        orig_payload[i] = (BYTE)(0x90u + i);
    }
    memset(retry_storage, 0x77, sizeof(retry_storage));
    BYTE *retry_buf = retry_storage + 4;

    TestStub stub;
    TestChannel chnl;
    TestRpcOleMessage m;
    DWORD fault = 0;

    // 4a. CallCat=SYNCHRONOUS (1) + SERVERCALL_ISHANDLED -> CALLTYPE_NESTED (2), tick > 0
    reset_stub(&stub, HR_CUSTOM_OK);
    reset_channel(&chnl, retry_buf, S_OK);
    ctx->filter->handle_calls = 0;
    ctx->filter->decision = SERVERCALL_ISHANDLED;
    ctx->filter->last_iface_info = (void *)(uintptr_t)0x1u;
    init_msg(&m, ctx->sif, orig_payload, sizeof(orig_payload), 3u, 0u);
    fault = 0xDEAD0041u;
    HRESULT hr = g_sta_invoke(&m, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault);
    ctx->nested_sync_calltype = ctx->filter->last_call_type;
    ctx->nested_sync_ticks = ctx->filter->last_tick_count;
    ctx->nested_sync_iface = ctx->filter->last_iface_info;
    ctx->nested_sync_htask = ctx->filter->last_htask;
    if (hr != HR_CUSTOM_OK || fault != 0u || stub.invoke_calls != 1u
        || ctx->filter->handle_calls != 1u
        || chnl.get_dest_ctx_calls != 0u || chnl.get_buffer2_calls != 0u) {
        ctx->failed_step = 1;
        SetEvent(ctx->wait_event);
        return 0;
    }

    // 4b. CallCat=SYNCHRONOUS (1) + SERVERCALL_REJECTED -> CALLTYPE_NESTED (2) + retry copy
    reset_stub(&stub, HR_CUSTOM_OK);
    reset_channel(&chnl, retry_buf, S_OK);
    memset(retry_storage, 0x77, sizeof(retry_storage));
    ctx->filter->handle_calls = 0;
    ctx->filter->decision = SERVERCALL_REJECTED;
    init_msg(&m, ctx->sif, orig_payload, sizeof(orig_payload), 4u, 0u);
    fault = 0xDEAD0042u;
    hr = g_sta_invoke(&m, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault);
    ctx->nested_rej_calltype = ctx->filter->last_call_type;
    ctx->nested_rej_ticks = ctx->filter->last_tick_count;
    if (hr != HR_RPC_E_CALL_REJECTED || fault != 0u || stub.invoke_calls != 0u
        || ctx->filter->handle_calls != 1u
        || chnl.get_dest_ctx_calls != 1u || chnl.get_buffer2_calls != 1u
        || m.Buffer != retry_buf
        || memcmp(retry_buf, orig_payload, sizeof(orig_payload)) != 0
        || retry_storage[3] != 0x77u || retry_storage[4 + sizeof(orig_payload)] != 0x77u) {
        ctx->failed_step = 2;
        SetEvent(ctx->wait_event);
        return 0;
    }

    // 4c. CallCat=ASYNC (2) + SERVERCALL_REJECTED -> CALLTYPE_ASYNC_CALLPENDING (5), tick == 0, stub runs
    reset_stub(&stub, S_FALSE);
    reset_channel(&chnl, retry_buf, S_OK);
    ctx->filter->handle_calls = 0;
    ctx->filter->decision = SERVERCALL_REJECTED;
    ctx->filter->last_tick_count = 0x7777u;
    ctx->filter->last_iface_info = (void *)(uintptr_t)0x2u;
    init_msg(&m, ctx->sif, orig_payload, sizeof(orig_payload), 5u, 0u);
    fault = 0xDEAD0043u;
    hr = g_sta_invoke(&m, CALLCAT_ASYNC, &stub, &chnl, NULL, NULL, &fault);
    ctx->nested_async_calltype = ctx->filter->last_call_type;
    ctx->nested_async_ticks = ctx->filter->last_tick_count;
    if (hr != S_FALSE || fault != 0u || stub.invoke_calls != 1u
        || ctx->filter->handle_calls != 1u || ctx->filter->last_iface_info != NULL
        || chnl.get_dest_ctx_calls != 0u || chnl.get_buffer2_calls != 0u) {
        ctx->failed_step = 3;
        SetEvent(ctx->wait_event);
        return 0;
    }

    // 4d. CallCat=INPUTSYNC (3) + SERVERCALL_RETRYLATER -> CALLTYPE_NESTED (2), tick > 0, stub runs
    reset_stub(&stub, HR_CUSTOM_ERR);
    reset_channel(&chnl, retry_buf, S_OK);
    ctx->filter->handle_calls = 0;
    ctx->filter->decision = SERVERCALL_RETRYLATER;
    ctx->filter->last_iface_info = (void *)(uintptr_t)0x3u;
    init_msg(&m, ctx->sif, orig_payload, sizeof(orig_payload), 6u, 0u);
    fault = 0xDEAD0044u;
    hr = g_sta_invoke(&m, CALLCAT_INPUTSYNC, &stub, &chnl, NULL, NULL, &fault);
    ctx->nested_input_calltype = ctx->filter->last_call_type;
    ctx->nested_input_ticks = ctx->filter->last_tick_count;
    if (hr != HR_CUSTOM_ERR || fault != 0u || stub.invoke_calls != 1u
        || ctx->filter->handle_calls != 1u || ctx->filter->last_iface_info != NULL
        || chnl.get_dest_ctx_calls != 0u || chnl.get_buffer2_calls != 0u) {
        ctx->failed_step = 4;
        SetEvent(ctx->wait_event);
        return 0;
    }

    SetEvent(ctx->wait_event);
    return 0;
}

// =============================================================================
// Section 5e worker thread: nested CoInitializeEx + CoUninitialize during Invoke
// =============================================================================
typedef struct {
    int failed_step;
} UninitWorkerCtx;

static DWORD WINAPI uninit_worker_thread(LPVOID param) {
    UninitWorkerCtx *ctx = (UninitWorkerCtx *)param;
    ctx->failed_step = 0;

    if (g_co_init(NULL, TEST_COINIT_APARTMENTTHREADED) != S_OK) {
        ctx->failed_step = 1;
        return 1;
    }
    if (g_co_init(NULL, TEST_COINIT_APARTMENTTHREADED) != S_FALSE) {
        g_co_uninit();
        ctx->failed_step = 2;
        return 1;
    }
    // First CoUninitialize keeps Classic STA alive (refcount 2 -> 1).
    g_co_uninit();

    TestRpcServerInterface sif;
    init_server_if(&sif, &IID_CUSTOM);
    BYTE payload[8] = { 1, 2, 3, 4, 5, 6, 7, 8 };
    TestRpcOleMessage m;
    init_msg(&m, &sif, payload, sizeof(payload), 3u, 0u);

    TestStub stub;
    TestChannel chnl;
    reset_stub(&stub, HR_CUSTOM_OK);
    reset_channel(&chnl, payload, S_OK);

    DWORD fault = 0xAAAAAAAAu;
    HRESULT hr = g_sta_invoke(&m, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault);
    if (hr != HR_CUSTOM_OK || fault != 0u || stub.invoke_calls != 1u) {
        g_co_uninit();
        ctx->failed_step = 3;
        return 1;
    }

    // Now invoke a stub that performs the final CoUninitialize() mid-call.
    reset_stub(&stub, S_FALSE);
    stub.nested_mode = 3;
    fault = 0xBBBBBBBBu;
    hr = g_sta_invoke(&m, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault);
    if (hr != S_FALSE || fault != 0u || stub.invoke_calls != 1u || stub.refs != 1) {
        ctx->failed_step = 4;
        return 1;
    }

    // Thread is now uninitialized: subsequent InternalSTAInvoke must be rejected.
    reset_stub(&stub, S_OK);
    fault = 0xCCCCCCCCu;
    hr = g_sta_invoke(&m, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault);
    if (!FAILED(hr) || stub.invoke_calls != 0u) {
        ctx->failed_step = 5;
        return 1;
    }
    return 0;
}

int main(void) {
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HMODULE user32  = LoadLibraryW(L"user32.dll");
    CHECK(combase != NULL && user32 != NULL);
    CHECK(is_port_builtin(combase) && is_port_builtin(user32));

    g_co_init       = (PFN_CoInitializeEx)(void *)GetProcAddress(combase, "CoInitializeEx");
    g_co_uninit     = (PFN_CoUninitialize)(void *)GetProcAddress(combase, "CoUninitialize");
    g_co_wait       = (PFN_CoWaitForMultipleHandles)(void *)GetProcAddress(combase, "CoWaitForMultipleHandles");
    g_co_reg_filter = (PFN_CoRegisterMessageFilter)(void *)GetProcAddress(combase, "CoRegisterMessageFilter");
    g_sta_invoke    = (PFN_InternalSTAInvoke)(void *)GetProcAddress(combase, "InternalSTAInvoke");
    CHECK(g_co_init && g_co_uninit && g_co_wait && g_co_reg_filter && g_sta_invoke);

    g_reg_class   = (PFN_RegisterClassExW)(void *)GetProcAddress(user32, "RegisterClassExW");
    g_unreg_class = (PFN_UnregisterClassW)(void *)GetProcAddress(user32, "UnregisterClassW");
    g_create_win  = (PFN_CreateWindowExW)(void *)GetProcAddress(user32, "CreateWindowExW");
    g_destroy_win = (PFN_DestroyWindow)(void *)GetProcAddress(user32, "DestroyWindow");
    g_post_msg    = (PFN_PostMessageW)(void *)GetProcAddress(user32, "PostMessageW");
    g_def_wndproc = (PFN_DefWindowProcW)(void *)GetProcAddress(user32, "DefWindowProcW");
    CHECK(g_reg_class && g_unreg_class && g_create_win && g_destroy_win && g_post_msg && g_def_wndproc);

    TestRpcServerInterface sif_custom;
    TestRpcServerInterface sif_custom2;
    init_server_if(&sif_custom, &IID_CUSTOM);
    init_server_if(&sif_custom2, &IID_CUSTOM2);

    BYTE orig_payload[23];
    for (size_t i = 0; i < sizeof(orig_payload); ++i) {
        orig_payload[i] = (BYTE)(0x10u + i);
    }
    BYTE retry_storage[32];
    BYTE *retry_buf = retry_storage + 4;

    TestStub stub;
    TestChannel chnl;
    TestRpcOleMessage msg;
    DWORD fault = 0;

    // =========================================================================
    // 1. Apartment gating: uninitialized and MTA threads must reject cleanly
    // =========================================================================
    reset_stub(&stub, S_OK);
    reset_channel(&chnl, retry_buf, S_OK);
    init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
    fault = 0x11111111u;
    CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)));
    CHECK(stub.invoke_calls == 0u && chnl.get_dest_ctx_calls == 0u && chnl.get_buffer2_calls == 0u);

    CHECK(g_co_init(NULL, TEST_COINIT_MULTITHREADED) == S_OK);
    fault = 0x22222222u;
    CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)));
    CHECK(stub.invoke_calls == 0u && chnl.get_dest_ctx_calls == 0u && chnl.get_buffer2_calls == 0u);
    g_co_uninit();

    // Initialize Classic STA for the remainder of the main-thread suite.
    CHECK(g_co_init(NULL, TEST_COINIT_APARTMENTTHREADED) == S_OK);

    // =========================================================================
    // 2. Win64 7-arg ABI, fault output zeroing, genuine delivery & HR preserve
    // =========================================================================
    {
        BYTE work_buf[23];
        memcpy(work_buf, orig_payload, sizeof(work_buf));
        reset_stub(&stub, HR_CUSTOM_OK);
        stub.mutate_payload = 1;
        reset_channel(&chnl, retry_buf, S_OK);
        init_msg(&msg, &sif_custom, work_buf, sizeof(work_buf), 0x8005u, 0x12345678u);

        // Pass bogus non-NULL values for ignored args 5 and 6 to prove arg7
        // (pdwFault at [rsp+0x38]) is what the Win64 export thunk forwards.
        fault = 0xDEADBEEFu;
        HRESULT hr = g_sta_invoke(
            &msg, CALLCAT_SYNCHRONOUS, &stub, &chnl,
            (void *)(uintptr_t)0xDEADBEEF12345678ULL,
            (void *)(uintptr_t)0xCAFEBABE87654321ULL,
            &fault
        );
        CHECK(hr == HR_CUSTOM_OK);
        CHECK(fault == 0u);
        CHECK(stub.invoke_calls == 1u && stub.unexpected_calls == 0u && stub.refs == 1);
        CHECK(stub.last_this == &stub && stub.last_msg == &msg && stub.last_chnl == &chnl);
        CHECK(stub.last_imethod == 0x8005u && msg.iMethod == 0x8005u);
        CHECK(stub.last_rpc_flags == 0x12345678u && stub.last_cb == sizeof(work_buf));
        CHECK(stub.last_buf == work_buf);
        CHECK(work_buf[0] == (BYTE)(orig_payload[0] ^ 0x5Au));
        CHECK(work_buf[1] == (BYTE)(orig_payload[1] ^ 0xA5u));
        CHECK(work_buf[2] == (BYTE)(orig_payload[2] ^ 0x3Cu));
        CHECK(work_buf[3] == (BYTE)(orig_payload[3] ^ 0xC3u));
        CHECK(chnl.get_dest_ctx_calls == 0u && chnl.get_buffer2_calls == 0u);
        CHECK(chnl.unexpected_calls == 0u && chnl.refs == 1);
    }

    // HRESULT preservation across success, failure, and stub-returned retry HRs.
    // Retail DDEInvokeInApartment skips MakeClassicRetryResponseMessage when
    // ClassicSTAThreadHandleIncomingCall returned S_OK, even if pStub->Invoke
    // returns RPC_E_CALL_REJECTED or RPC_E_SERVERCALL_RETRYLATER.
    {
        const HRESULT test_hrs[] = {
            S_OK,
            S_FALSE,
            HR_CUSTOM_OK,
            E_FAIL,
            HR_E_ACCESSDENIED,
            HR_CUSTOM_ERR,
            HR_RPC_E_CALL_REJECTED,
            HR_RPC_E_SERVERCALL_RETRYLATER,
            HR_RPC_E_UNEXPECTED,
        };
        for (size_t i = 0; i < sizeof(test_hrs) / sizeof(test_hrs[0]); ++i) {
            reset_stub(&stub, test_hrs[i]);
            reset_channel(&chnl, retry_buf, S_OK);
            init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u + (ULONG)i, 0u);
            fault = 0xF00D0000u | (DWORD)i;
            HRESULT hr = g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault);
            CHECK(hr == test_hrs[i]);
            CHECK(fault == 0u);
            CHECK(stub.invoke_calls == 1u && stub.unexpected_calls == 0u && stub.refs == 1);
            CHECK(chnl.get_dest_ctx_calls == 0u && chnl.get_buffer2_calls == 0u && chnl.refs == 1);
        }
    }

    // All three CallCat values deliver without a message filter.
    {
        const DWORD cats[3] = { CALLCAT_SYNCHRONOUS, CALLCAT_ASYNC, CALLCAT_INPUTSYNC };
        for (size_t i = 0; i < 3u; ++i) {
            reset_stub(&stub, HR_CUSTOM_OK);
            reset_channel(&chnl, retry_buf, S_OK);
            init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
            fault = 0xABCD0000u | (DWORD)i;
            CHECK(g_sta_invoke(&msg, cats[i], &stub, &chnl, NULL, NULL, &fault) == HR_CUSTOM_OK);
            CHECK(fault == 0u && stub.invoke_calls == 1u);
        }
    }

    // Odd-aligned pdwFault and odd-aligned pMsg with guard bytes intact.
    {
        BYTE fault_raw[8];
        memset(fault_raw, 0xA5, sizeof(fault_raw));
        DWORD sentinel = 0x13579BDFu;
        memcpy(fault_raw + 1, &sentinel, sizeof(sentinel));
        DWORD *odd_fault = (DWORD *)(void *)(fault_raw + 1);

        BYTE msg_raw[sizeof(TestRpcOleMessage) + 4];
        memset(msg_raw, 0x5A, sizeof(msg_raw));
        init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 9u, 0x428u);
        memcpy(msg_raw + 1, &msg, sizeof(msg));
        TestRpcOleMessage *odd_msg = (TestRpcOleMessage *)(void *)(msg_raw + 1);

        reset_stub(&stub, S_OK);
        reset_channel(&chnl, retry_buf, S_OK);
        CHECK(g_sta_invoke(odd_msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, odd_fault) == S_OK);
        DWORD got_fault = 0xFFFFFFFFu;
        memcpy(&got_fault, fault_raw + 1, sizeof(got_fault));
        CHECK(got_fault == 0u);
        CHECK(fault_raw[0] == 0xA5u && fault_raw[5] == 0xA5u && fault_raw[7] == 0xA5u);
        CHECK(msg_raw[0] == 0x5Au && msg_raw[1 + sizeof(TestRpcOleMessage)] == 0x5Au);
        CHECK(stub.invoke_calls == 1u && stub.last_msg == odd_msg && stub.last_imethod == 9u);
    }

    // =========================================================================
    // 3. IMessageFilter::HandleInComingCall & retry response (no modal loop)
    // =========================================================================
    TestFilter filter;
    reset_filter(&filter, SERVERCALL_ISHANDLED);
    void *prev_filter = (void *)(uintptr_t)0x1u;
    CHECK(g_co_reg_filter(&filter, &prev_filter) == S_OK && prev_filter == NULL && filter.refs == 2);

    // 3a. SERVERCALL_ISHANDLED across SYNCHRONOUS, ASYNC, INPUTSYNC
    {
        const struct {
            DWORD call_cat;
            DWORD expected_call_type;
        } cases[3] = {
            { CALLCAT_SYNCHRONOUS, CALLTYPE_TOPLEVEL },
            { CALLCAT_ASYNC,       CALLTYPE_ASYNC    },
            { CALLCAT_INPUTSYNC,   CALLTYPE_TOPLEVEL },
        };
        for (size_t i = 0; i < 3u; ++i) {
            filter.handle_calls = 0;
            filter.retry_rejected_calls = 0;
            filter.decision = SERVERCALL_ISHANDLED;
            filter.last_tick_count = 0x9999u;
            filter.last_iface_info = (void *)(uintptr_t)0x9u;
            filter.last_htask = (void *)(uintptr_t)0x9u;
            reset_stub(&stub, HR_CUSTOM_OK);
            reset_channel(&chnl, retry_buf, S_OK);
            init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
            fault = 0x33330000u | (DWORD)i;
            CHECK(g_sta_invoke(&msg, cases[i].call_cat, &stub, &chnl, NULL, NULL, &fault) == HR_CUSTOM_OK);
            CHECK(fault == 0u);
            CHECK(filter.handle_calls == 1u && filter.last_this == &filter);
            CHECK(filter.last_call_type == cases[i].expected_call_type);
            CHECK(filter.last_htask == NULL && filter.last_tick_count == 0u);
            CHECK(filter.last_iface_info == NULL);
            CHECK(filter.retry_rejected_calls == 0u && filter.refs == 2);
            CHECK(stub.invoke_calls == 1u && chnl.get_dest_ctx_calls == 0u && chnl.get_buffer2_calls == 0u);
        }
    }

    // 3b. CALLCAT_SYNCHRONOUS rejection + MakeClassicRetryResponseMessage copy
    {
        const struct {
            DWORD   decision;
            HRESULT expected_hr;
        } rej_cases[3] = {
            { SERVERCALL_REJECTED,   HR_RPC_E_CALL_REJECTED         },
            { SERVERCALL_RETRYLATER, HR_RPC_E_SERVERCALL_RETRYLATER },
            { 99u,                   HR_RPC_E_UNEXPECTED            },
        };
        for (size_t i = 0; i < 3u; ++i) {
            filter.handle_calls = 0;
            filter.decision = rej_cases[i].decision;
            filter.last_iface_info = (void *)(uintptr_t)0x1u;
            reset_stub(&stub, HR_CUSTOM_OK);
            memset(retry_storage, 0xCC, sizeof(retry_storage));
            reset_channel(&chnl, retry_buf, S_OK);
            init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 5u, 0x10u);
            fault = 0x44440000u | (DWORD)i;

            HRESULT hr = g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault);
            CHECK(hr == rej_cases[i].expected_hr);
            CHECK(fault == 0u);
            CHECK(filter.handle_calls == 1u && filter.last_call_type == CALLTYPE_TOPLEVEL);
            CHECK(filter.last_tick_count == 0u && filter.last_iface_info == NULL);
            CHECK(stub.invoke_calls == 0u && stub.unexpected_calls == 0u && stub.refs == 1);
            CHECK(chnl.get_dest_ctx_calls == 1u && chnl.last_dest_this == &chnl);
            CHECK(chnl.saw_nonnull_pdw == 1 && chnl.saw_null_ppv == 1);
            CHECK(chnl.get_buffer2_calls == 1u && chnl.last_buf2_this == &chnl);
            CHECK(chnl.last_buf2_msg == &msg && chnl.saw_nonnull_iid == 1);
            CHECK(memcmp(&chnl.saw_iid, &IID_CUSTOM, sizeof(TestGuid)) == 0);
            CHECK(chnl.saw_old_buf == orig_payload && chnl.saw_old_cb == sizeof(orig_payload));
            CHECK(chnl.unexpected_calls == 0u && chnl.refs == 1);
            CHECK(msg.Buffer == retry_buf);
            CHECK(memcmp(retry_buf, orig_payload, sizeof(orig_payload)) == 0);
            CHECK(retry_storage[3] == 0xCCu && retry_storage[4 + sizeof(orig_payload)] == 0xCCu);
        }
    }

    // 3c. Retry with cbBuffer == 0 and old_buf == NULL (no copy fault)
    {
        filter.handle_calls = 0;
        filter.decision = SERVERCALL_RETRYLATER;
        reset_stub(&stub, S_OK);
        memset(retry_storage, 0xEE, sizeof(retry_storage));
        reset_channel(&chnl, retry_buf, S_OK);
        init_msg(&msg, &sif_custom, NULL, 0u, 3u, 0u);
        fault = 0x55550001u;
        CHECK(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)
              == HR_RPC_E_SERVERCALL_RETRYLATER);
        CHECK(fault == 0u && stub.invoke_calls == 0u);
        CHECK(chnl.get_dest_ctx_calls == 1u && chnl.get_buffer2_calls == 1u);
        CHECK(msg.Buffer == retry_buf && retry_buf[0] == 0xEEu);
    }

    // 3d. Retry when GetBuffer2 fails (overrides retry HR, no copy) vs S_FALSE (>= 0)
    {
        filter.handle_calls = 0;
        filter.decision = SERVERCALL_RETRYLATER;
        reset_stub(&stub, S_OK);
        memset(retry_storage, 0xBB, sizeof(retry_storage));
        reset_channel(&chnl, retry_buf, HR_E_OUTOFMEMORY);
        init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
        fault = 0x55550002u;
        CHECK(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)
              == HR_E_OUTOFMEMORY);
        CHECK(fault == 0u && stub.invoke_calls == 0u);
        CHECK(chnl.get_dest_ctx_calls == 1u && chnl.get_buffer2_calls == 1u);
        CHECK(msg.Buffer == orig_payload && retry_buf[0] == 0xBBu);

        // Non-negative GetBuffer2 HR (S_FALSE) still copies and returns original retry HR.
        filter.handle_calls = 0;
        filter.decision = SERVERCALL_REJECTED;
        memset(retry_storage, 0xDD, sizeof(retry_storage));
        reset_channel(&chnl, retry_buf, S_FALSE);
        init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
        fault = 0x55550003u;
        CHECK(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)
              == HR_RPC_E_CALL_REJECTED);
        CHECK(fault == 0u && msg.Buffer == retry_buf);
        CHECK(memcmp(retry_buf, orig_payload, sizeof(orig_payload)) == 0);
    }

    // 3e. CALLCAT_ASYNC (2) and CALLCAT_INPUTSYNC (3) call filter but ignore rejection
    {
        const DWORD decisions[3] = { SERVERCALL_REJECTED, SERVERCALL_RETRYLATER, 77u };
        for (size_t i = 0; i < 3u; ++i) {
            filter.handle_calls = 0;
            filter.decision = decisions[i];
            reset_stub(&stub, HR_CUSTOM_OK);
            reset_channel(&chnl, retry_buf, S_OK);
            init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
            fault = 0x66660000u | (DWORD)i;
            CHECK(g_sta_invoke(&msg, CALLCAT_ASYNC, &stub, &chnl, NULL, NULL, &fault) == HR_CUSTOM_OK);
            CHECK(fault == 0u && filter.handle_calls == 1u && filter.last_call_type == CALLTYPE_ASYNC);
            CHECK(filter.last_tick_count == 0u && filter.last_iface_info == NULL);
            CHECK(stub.invoke_calls == 1u && chnl.get_dest_ctx_calls == 0u && chnl.get_buffer2_calls == 0u);

            filter.handle_calls = 0;
            reset_stub(&stub, HR_CUSTOM_ERR);
            reset_channel(&chnl, retry_buf, S_OK);
            init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 4u, 0u);
            fault = 0x66661000u | (DWORD)i;
            CHECK(g_sta_invoke(&msg, CALLCAT_INPUTSYNC, &stub, &chnl, NULL, NULL, &fault) == HR_CUSTOM_ERR);
            CHECK(fault == 0u && filter.handle_calls == 1u && filter.last_call_type == CALLTYPE_TOPLEVEL);
            CHECK(filter.last_tick_count == 0u && filter.last_iface_info == NULL);
            CHECK(stub.invoke_calls == 1u && chnl.get_dest_ctx_calls == 0u && chnl.get_buffer2_calls == 0u);
        }
    }

    // 3f. System IID bypass: IRundown, IRemUnknown, IRemUnknown2, IRemUnknown3
    {
        const TestGuid *sys_iids[4] = {
            &IID_IRUNDOWN, &IID_IREMUNKNOWN, &IID_IREMUNKNOWN2, &IID_IREMUNKNOWN3
        };
        filter.decision = SERVERCALL_REJECTED;
        for (size_t i = 0; i < 4u; ++i) {
            TestRpcServerInterface sys_sif;
            init_server_if(&sys_sif, sys_iids[i]);
            filter.handle_calls = 0;
            reset_stub(&stub, HR_CUSTOM_OK);
            reset_channel(&chnl, retry_buf, S_OK);
            init_msg(&msg, &sys_sif, orig_payload, sizeof(orig_payload), 3u, 0u);
            fault = 0x77770000u | (DWORD)i;
            CHECK(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault) == HR_CUSTOM_OK);
            CHECK(fault == 0u && filter.handle_calls == 0u && stub.invoke_calls == 1u);
            CHECK(chnl.get_dest_ctx_calls == 0u && chnl.get_buffer2_calls == 0u);
        }
    }

    // =========================================================================
    // 4. Active Classic STA modal loop (CoWaitForMultipleHandles):
    //    CALLTYPE_NESTED (2) with elapsed_ms() & CALLTYPE_ASYNC_CALLPENDING (5)
    // =========================================================================
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = modal_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroSta428ModalClass";
    CHECK(g_reg_class(&wc) != 0);

    HWND hwnd = g_create_win(
        0u, wc.lpszClassName, L"", WS_POPUP, 0, 0, 16, 16, NULL, NULL, hinst, NULL
    );
    CHECK(hwnd != NULL);

    HANDLE modal_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(modal_ev != NULL);

    memset(&g_modal_ctx, 0, sizeof(g_modal_ctx));
    g_modal_ctx.wait_event = modal_ev;
    g_modal_ctx.filter = &filter;
    g_modal_ctx.sif = &sif_custom;

    CHECK(g_post_msg(hwnd, MSG_MODAL_INVOKE, 0u, 0));
    DWORD wait_idx = 99u;
    CHECK(g_co_wait(TEST_COWAIT_DISPATCH_WIN_MSGS, 3000u, 1u, &modal_ev, &wait_idx) == S_OK);
    CHECK(wait_idx == 0u && g_modal_ctx.ran == 1 && g_modal_ctx.failed_step == 0);
    CHECK(filter.pending_calls >= 1u && filter.refs == 2);
    CHECK(g_modal_ctx.nested_sync_calltype == CALLTYPE_NESTED);
    CHECK(g_modal_ctx.nested_sync_ticks >= 10u && g_modal_ctx.nested_sync_ticks < 10000u);
    CHECK(g_modal_ctx.nested_sync_iface == NULL && g_modal_ctx.nested_sync_htask == NULL);
    CHECK(g_modal_ctx.nested_rej_calltype == CALLTYPE_NESTED);
    CHECK(g_modal_ctx.nested_rej_ticks >= 10u && g_modal_ctx.nested_rej_ticks < 10000u);
    CHECK(g_modal_ctx.nested_async_calltype == CALLTYPE_ASYNC_CALLPENDING);
    CHECK(g_modal_ctx.nested_async_ticks == 0u);
    CHECK(g_modal_ctx.nested_input_calltype == CALLTYPE_NESTED);
    CHECK(g_modal_ctx.nested_input_ticks >= 10u && g_modal_ctx.nested_input_ticks < 10000u);

    // After modal loop exits, CallCat=1 returns to CALLTYPE_TOPLEVEL (1), tick == 0.
    filter.handle_calls = 0;
    filter.decision = SERVERCALL_ISHANDLED;
    filter.last_tick_count = 0x5555u;
    reset_stub(&stub, S_OK);
    reset_channel(&chnl, retry_buf, S_OK);
    init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
    fault = 0x88880001u;
    CHECK(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault) == S_OK);
    CHECK(fault == 0u && filter.handle_calls == 1u);
    CHECK(filter.last_call_type == CALLTYPE_TOPLEVEL && filter.last_tick_count == 0u);

    // =========================================================================
    // 5. Reentrancy and bounded state
    // =========================================================================
    // 5a-1. 3-level nested InternalSTAInvoke inside pStub->Invoke
    {
        BYTE outer_payload[8] = { 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88 };
        filter.handle_calls = 0;
        filter.decision = SERVERCALL_ISHANDLED;
        reset_stub(&stub, S_OK);
        stub.mutate_payload = 1;
        stub.nested_mode = 1;
        stub.nested_depth = 0;
        stub.nested_max_depth = 2; // levels 0 -> 1 -> 2 (3 invocations)
        stub.nested_sif = &sif_custom2;
        reset_channel(&chnl, retry_buf, S_OK);
        init_msg(&msg, &sif_custom, outer_payload, sizeof(outer_payload), 3u, 0u);
        fault = 0x99990001u;
        CHECK(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)
              == (HRESULT)0x00040100L);
        CHECK(fault == 0u && stub.nested_failed == 0 && stub.nested_depth == 0);
        CHECK(stub.invoke_calls == 3u && filter.handle_calls == 3u && stub.refs == 1);
        CHECK(outer_payload[0] == (BYTE)(0x11u ^ 0x5Au));
    }

    // 5a-2. Outer stub succeeds while nested InternalSTAInvoke is rejected by filter
    {
        BYTE outer_payload[8] = { 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8 };
        BYTE inner_orig[12]   = { 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x3B, 0x3C };
        BYTE inner_retry[16];
        memset(inner_retry, 0x66, sizeof(inner_retry));

        TestRpcServerInterface sif_remunk;
        init_server_if(&sif_remunk, &IID_IREMUNKNOWN);
        TestChannel inner_chnl;
        reset_channel(&inner_chnl, inner_retry, S_OK);

        filter.handle_calls = 0;
        filter.decision = SERVERCALL_RETRYLATER;
        reset_stub(&stub, HR_CUSTOM_OK);
        stub.nested_mode = 2;
        stub.nested_chnl = &inner_chnl;
        stub.nested_sif = &sif_custom;
        stub.nested_orig_buf = inner_orig;
        stub.nested_retry_buf = inner_retry;
        stub.nested_cb = sizeof(inner_orig);
        reset_channel(&chnl, retry_buf, S_OK);

        // Outer uses IID_IREMUNKNOWN to bypass filter; inner uses IID_CUSTOM and hits filter.
        init_msg(&msg, &sif_remunk, outer_payload, sizeof(outer_payload), 3u, 0u);
        fault = 0x99990002u;
        CHECK(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault) == HR_CUSTOM_OK);
        CHECK(fault == 0u && stub.nested_failed == 0);
        CHECK(stub.nested_inner_hr == HR_RPC_E_SERVERCALL_RETRYLATER && stub.nested_inner_fault == 0u);
        CHECK(filter.handle_calls == 1u && inner_chnl.get_dest_ctx_calls == 1u && inner_chnl.get_buffer2_calls == 1u);
        CHECK(memcmp(inner_retry, inner_orig, sizeof(inner_orig)) == 0);
        CHECK(msg.Buffer == outer_payload && outer_payload[0] == 0xA1u);
    }

    // 5b. Reentrant IMessageFilter::HandleInComingCall:
    //     self-revoke, self-replace, and reentrant InternalSTAInvoke
    {
        // Self-revoke inside HandleInComingCall
        filter.handle_calls = 0;
        filter.decision = SERVERCALL_ISHANDLED;
        filter.action = 1;
        filter.action_hr = E_FAIL;
        reset_stub(&stub, HR_CUSTOM_OK);
        reset_channel(&chnl, retry_buf, S_OK);
        init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
        fault = 0x99990003u;
        CHECK(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault) == HR_CUSTOM_OK);
        CHECK(fault == 0u && filter.action_hr == S_OK && filter.handle_calls == 1u && filter.refs == 1);
        CHECK(stub.invoke_calls == 1u);

        // Subsequent call runs with no filter registered.
        reset_stub(&stub, S_FALSE);
        fault = 0x99990004u;
        CHECK(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault) == S_FALSE);
        CHECK(fault == 0u && filter.handle_calls == 1u && stub.invoke_calls == 1u);

        // Self-replace with filter2 inside HandleInComingCall while rejecting current call
        TestFilter filter2;
        reset_filter(&filter2, SERVERCALL_ISHANDLED);
        CHECK(g_co_reg_filter(&filter, NULL) == S_OK && filter.refs == 2);
        filter.handle_calls = 0;
        filter.decision = SERVERCALL_REJECTED;
        filter.action = 2;
        filter.alt_filter = &filter2;
        filter.action_hr = E_FAIL;
        reset_stub(&stub, HR_CUSTOM_OK);
        memset(retry_storage, 0x44, sizeof(retry_storage));
        reset_channel(&chnl, retry_buf, S_OK);
        init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
        fault = 0x99990005u;
        CHECK(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)
              == HR_RPC_E_CALL_REJECTED);
        CHECK(fault == 0u && filter.action_hr == S_OK && filter.refs == 1 && filter2.refs == 2);
        CHECK(stub.invoke_calls == 0u && memcmp(retry_buf, orig_payload, sizeof(orig_payload)) == 0);

        // Next call hits filter2 (not filter), and filter2 reenters InternalSTAInvoke once.
        TestStub re_stub;
        reset_stub(&re_stub, S_FALSE);
        filter2.handle_calls = 0;
        filter2.decision = SERVERCALL_ISHANDLED;
        filter2.action = 3;
        filter2.action_hr = E_FAIL;
        filter2.reenter_stub = &re_stub;
        filter2.reenter_chnl = &chnl;
        filter2.reenter_sif = &sif_custom2;
        reset_stub(&stub, HR_CUSTOM_OK);
        init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
        fault = 0x99990006u;
        CHECK(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault) == HR_CUSTOM_OK);
        CHECK(fault == 0u && filter2.action_hr == S_FALSE && filter2.reenter_fault == 0u);
        CHECK(filter2.handle_calls == 2u && re_stub.invoke_calls == 1u && stub.invoke_calls == 1u);
        CHECK(filter.handle_calls == 1u && filter2.refs == 2);

        // Restore filter as active STA filter and verify filter2 drops back to ref 1.
        CHECK(g_co_reg_filter(&filter, NULL) == S_OK && filter.refs == 2 && filter2.refs == 1);
    }

    // 5c. Reentrant InternalSTAInvoke inside IInternalChannelBuffer::GetBuffer2
    {
        TestRpcServerInterface sif_remunk;
        init_server_if(&sif_remunk, &IID_IREMUNKNOWN);
        TestStub re_stub;
        reset_stub(&re_stub, HR_CUSTOM_OK);

        filter.handle_calls = 0;
        filter.decision = SERVERCALL_REJECTED;
        reset_stub(&stub, E_FAIL);
        memset(retry_storage, 0x22, sizeof(retry_storage));
        reset_channel(&chnl, retry_buf, S_OK);
        chnl.reenter_mode = 1;
        chnl.reenter_stub = &re_stub;
        chnl.reenter_sif = &sif_remunk;
        chnl.reenter_hr = E_FAIL;

        init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
        fault = 0x99990007u;
        CHECK(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)
              == HR_RPC_E_CALL_REJECTED);
        CHECK(fault == 0u && chnl.reenter_hr == HR_CUSTOM_OK && chnl.reenter_fault == 0u);
        CHECK(re_stub.invoke_calls == 1u && stub.invoke_calls == 0u);
        CHECK(msg.Buffer == retry_buf && memcmp(retry_buf, orig_payload, sizeof(orig_payload)) == 0);
    }

    // 5d. Bounded-state sequential loop (32 alternating calls, zero refcount drift)
    {
        for (int i = 0; i < 32; ++i) {
            int reject = (i & 1);
            filter.decision = reject ? SERVERCALL_RETRYLATER : SERVERCALL_ISHANDLED;
            reset_stub(&stub, HR_CUSTOM_OK);
            reset_channel(&chnl, retry_buf, S_OK);
            init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
            fault = 0xAAAA0000u | (DWORD)i;
            HRESULT hr = g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault);
            CHECK(hr == (reject ? HR_RPC_E_SERVERCALL_RETRYLATER : HR_CUSTOM_OK));
            CHECK(fault == 0u && stub.refs == 1 && chnl.refs == 1 && filter.refs == 2);
        }
        CHECK(g_co_reg_filter(NULL, NULL) == S_OK && filter.refs == 1);
    }

    // 5e. Nested CoInitializeEx + CoUninitialize mid-Invoke on dedicated STA thread
    {
        UninitWorkerCtx wctx;
        wctx.failed_step = -1;
        HANDLE th = CreateThread(NULL, 0, uninit_worker_thread, &wctx, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 3000u) == WAIT_OBJECT_0);
        DWORD exit_code = 99u;
        CHECK(GetExitCodeThread(th, &exit_code) && exit_code == 0u && wctx.failed_step == 0);
        CHECK(CloseHandle(th));
    }

    // =========================================================================
    // 6. Invalid inputs, vtable validation, and guard-page safety (no SEH faults)
    // =========================================================================
    BYTE *guard_pair = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(guard_pair != NULL);
    BYTE *guard = guard_pair + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    BYTE *ro_page = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(ro_page != NULL);
    memset(ro_page, 0x33, 64u);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // 6a. NULL pointer arguments and NULL reserved2[1]
    reset_stub(&stub, S_OK);
    reset_channel(&chnl, retry_buf, S_OK);
    init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
    fault = 0xBBBB0001u;
    CHECK(FAILED(g_sta_invoke(NULL, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)));
    CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, NULL, &chnl, NULL, NULL, &fault)));
    CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, NULL, NULL, NULL, &fault)));
    CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, NULL)));
    CHECK(stub.invoke_calls == 0u && chnl.get_dest_ctx_calls == 0u && chnl.get_buffer2_calls == 0u);

    init_msg(&msg, NULL, orig_payload, sizeof(orig_payload), 3u, 0u);
    CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)));
    CHECK(stub.invoke_calls == 0u);

    // 6b. Inaccessible / straddling / read-only pMsg, reserved2[1], and pdwFault
    init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
    CHECK(FAILED(g_sta_invoke((TestRpcOleMessage *)(void *)guard, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)));
    CHECK(FAILED(g_sta_invoke((TestRpcOleMessage *)(void *)(guard - 16), CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)));
    CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, (DWORD *)(void *)guard)));
    CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, (DWORD *)(void *)(guard - 2))));
    CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, (DWORD *)(void *)ro_page)));

    init_msg(&msg, (TestRpcServerInterface *)(void *)guard, orig_payload, sizeof(orig_payload), 3u, 0u);
    CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)));
    // Straddling RPC_SERVER_INTERFACE: InterfaceId at +0x04..+0x14 crosses into guard page.
    memset(guard - 8, 0, 8u);
    init_msg(&msg, (TestRpcServerInterface *)(void *)(guard - 8), orig_payload, sizeof(orig_payload), 3u, 0u);
    CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)));
    CHECK(stub.invoke_calls == 0u);

    // 6c. Malformed pStub (NULL vtable, guard vtable, NULL slot 5, non-exec slot 5)
    {
        BYTE non_exec_data[16];
        memset(non_exec_data, 0xC3, sizeof(non_exec_data));
        void *bad_stub_vtbl[10];
        memcpy(bad_stub_vtbl, g_stub_vtbl, sizeof(bad_stub_vtbl));

        TestStub bad_stub;
        reset_stub(&bad_stub, S_OK);
        init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);

        bad_stub.vtbl = NULL;
        CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &bad_stub, &chnl, NULL, NULL, &fault)));

        bad_stub.vtbl = (void **)(void *)guard;
        CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &bad_stub, &chnl, NULL, NULL, &fault)));

        bad_stub_vtbl[5] = NULL;
        bad_stub.vtbl = bad_stub_vtbl;
        CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &bad_stub, &chnl, NULL, NULL, &fault)));

        bad_stub_vtbl[5] = non_exec_data;
        CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &bad_stub, &chnl, NULL, NULL, &fault)));
    }

    // 6d. Malformed IMessageFilter with NULL slot 3 (HandleInComingCall)
    {
        void *bad_filter_vtbl[6] = {
            (void *)filter_qi,
            (void *)filter_addref,
            (void *)filter_release,
            NULL, // missing HandleInComingCall
            (void *)filter_retry_rejected,
            (void *)filter_message_pending,
        };
        TestFilter bad_filter;
        reset_filter(&bad_filter, SERVERCALL_ISHANDLED);
        bad_filter.vtbl = bad_filter_vtbl;

        HRESULT reg_hr = g_co_reg_filter(&bad_filter, NULL);
        if (reg_hr == S_OK) {
            reset_stub(&stub, S_OK);
            init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);
            CHECK(FAILED(g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault)));
            CHECK(stub.invoke_calls == 0u);
            CHECK(g_co_reg_filter(NULL, NULL) == S_OK && bad_filter.refs == 1);
        } else {
            CHECK(FAILED(reg_hr));
        }
    }

    // 6e. Malformed pChnl and invalid buffers on the retry path
    reset_filter(&filter, SERVERCALL_REJECTED);
    CHECK(g_co_reg_filter(&filter, NULL) == S_OK && filter.refs == 2);
    {
        BYTE non_exec_data[16];
        memset(non_exec_data, 0xC3, sizeof(non_exec_data));
        void *bad_chnl_vtbl[24];
        TestChannel bad_chnl;

        reset_stub(&stub, S_OK);
        init_msg(&msg, &sif_custom, orig_payload, sizeof(orig_payload), 3u, 0u);

        // NULL vtable & guard vtable
        reset_channel(&bad_chnl, retry_buf, S_OK);
        bad_chnl.vtbl = NULL;
        HRESULT hr = g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &bad_chnl, NULL, NULL, &fault);
        CHECK(FAILED(hr) && hr != HR_RPC_E_CALL_REJECTED && stub.invoke_calls == 0u);

        bad_chnl.vtbl = (void **)(void *)guard;
        hr = g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &bad_chnl, NULL, NULL, &fault);
        CHECK(FAILED(hr) && hr != HR_RPC_E_CALL_REJECTED && stub.invoke_calls == 0u);

        // Slot 6 (GetDestCtx) NULL & non-executable
        memcpy(bad_chnl_vtbl, g_chnl_vtbl, sizeof(bad_chnl_vtbl));
        bad_chnl_vtbl[6] = NULL;
        bad_chnl.vtbl = bad_chnl_vtbl;
        hr = g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &bad_chnl, NULL, NULL, &fault);
        CHECK(FAILED(hr) && hr != HR_RPC_E_CALL_REJECTED && stub.invoke_calls == 0u);

        bad_chnl_vtbl[6] = non_exec_data;
        hr = g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &bad_chnl, NULL, NULL, &fault);
        CHECK(FAILED(hr) && hr != HR_RPC_E_CALL_REJECTED && stub.invoke_calls == 0u);

        // Slot 20 (GetBuffer2) NULL & non-executable
        memcpy(bad_chnl_vtbl, g_chnl_vtbl, sizeof(bad_chnl_vtbl));
        bad_chnl_vtbl[20] = NULL;
        bad_chnl.vtbl = bad_chnl_vtbl;
        hr = g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &bad_chnl, NULL, NULL, &fault);
        CHECK(FAILED(hr) && hr != HR_RPC_E_CALL_REJECTED && stub.invoke_calls == 0u);

        bad_chnl_vtbl[20] = non_exec_data;
        hr = g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &bad_chnl, NULL, NULL, &fault);
        CHECK(FAILED(hr) && hr != HR_RPC_E_CALL_REJECTED && stub.invoke_calls == 0u);

        // Truncated 20-slot vtable ending right before guard page (slot 20 inaccessible)
        void **trunc_vtbl = (void **)(void *)(guard - 20u * sizeof(void *));
        memcpy(trunc_vtbl, g_chnl_vtbl, 20u * sizeof(void *));
        bad_chnl.vtbl = trunc_vtbl;
        hr = g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &bad_chnl, NULL, NULL, &fault);
        CHECK(FAILED(hr) && hr != HR_RPC_E_CALL_REJECTED && stub.invoke_calls == 0u);

        // Inaccessible / straddling source buffer (old_buf) on retry copy
        reset_channel(&chnl, retry_buf, S_OK);
        init_msg(&msg, &sif_custom, guard, 16u, 3u, 0u);
        hr = g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault);
        CHECK(FAILED(hr) && hr != HR_RPC_E_CALL_REJECTED && stub.invoke_calls == 0u);

        memset(guard - 8, 0x12, 8u);
        reset_channel(&chnl, retry_buf, S_OK);
        init_msg(&msg, &sif_custom, guard - 8, 16u, 3u, 0u);
        hr = g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault);
        CHECK(FAILED(hr) && hr != HR_RPC_E_CALL_REJECTED && stub.invoke_calls == 0u);

        // Invalid destination buffers returned by GetBuffer2 (NULL, guard, straddle, read-only)
        void *bad_dsts[4] = { NULL, guard, guard - 8, ro_page };
        for (size_t i = 0; i < 4u; ++i) {
            reset_channel(&chnl, bad_dsts[i], S_OK);
            init_msg(&msg, &sif_custom, orig_payload, 16u, 3u, 0u);
            hr = g_sta_invoke(&msg, CALLCAT_SYNCHRONOUS, &stub, &chnl, NULL, NULL, &fault);
            CHECK(FAILED(hr) && hr != HR_RPC_E_CALL_REJECTED && stub.invoke_calls == 0u);
        }
    }

    CHECK(g_co_reg_filter(NULL, NULL) == S_OK && filter.refs == 1);
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(guard_pair, 0u, MEM_RELEASE));
    CHECK(CloseHandle(modal_ev));
    CHECK(g_destroy_win(hwnd));
    CHECK(g_unreg_class(wc.lpszClassName, hinst));
    g_co_uninit();
    CHECK(FreeLibrary(user32));
    CHECK(FreeLibrary(combase));

    puts("PASS zero_sta428");
    return 0;
}
