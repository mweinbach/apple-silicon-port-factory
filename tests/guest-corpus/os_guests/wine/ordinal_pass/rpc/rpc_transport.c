// Exercise the local NDR32 request/reply path, dispatch context, status
// propagation, one-shot asynchronous consumption and stale message checks.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcasync.h>
#define GET(fn) __typeof__(&fn) p##fn = (void *)GetProcAddress(rpc, #fn); CHECK(p##fn)
static __typeof__(&I_RpcGetBuffer) allocate;
static __typeof__(&I_RpcGetCurrentCallHandle) current;
static __typeof__(&I_RpcBindingInqLocalClientPID) get_pid;
static __typeof__(&I_RpcBindingIsClientLocal) get_local;
static __typeof__(&RpcServerTestCancel) test_cancel;
static __typeof__(&RpcCancelThreadEx) cancel;
static __typeof__(&RpcAsyncGetCallStatus) status;
static unsigned calls, notified, apcs;
static __typeof__(&RpcAsyncCompleteCall) finish;
static void WINAPI alert(PRPC_ASYNC_STATE state, void *data, RPC_ASYNC_EVENT event) {
    if (!data && event==RpcCallComplete && !status(state) && !finish(state,NULL)) ++apcs;
}

static void __RPC_STUB dispatch(PRPC_MESSAGE m) {
    ULONG pid = 0;
    unsigned int local = 0;
    if (!m || m->ProcNum || m->BufferLength != 4 || !m->Buffer) return;
    unsigned input = *(unsigned *)m->Buffer;
    if (!current() || current() != m->Handle || get_pid(NULL, &pid)
        || pid != GetCurrentProcessId() || get_local(NULL, &local) || local != 1
        || test_cancel(m->Handle) != RPC_S_NOT_CANCELLED) return;
    ++calls;
    if (input == 77) {
        if (!cancel(GetCurrentThread(), 0) && !test_cancel(NULL)) return;
        --calls;
    }
    m->BufferLength = 8;
    if (allocate(m)) return;
    *(uint64_t *)m->Buffer = (uint64_t)input * input + 3;
}

static void WINAPI notification(PRPC_ASYNC_STATE state, void *user, RPC_ASYNC_EVENT event) {
    if (!user && event == RpcCallComplete && status(state) == RPC_S_CALL_CANCELLED) ++notified;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    GET(RpcServerUseProtseqEpA);
    GET(RpcServerRegisterIf);
    GET(RpcServerUnregisterIf);
    GET(RpcServerInqBindings);
    GET(RpcBindingVectorFree);
    GET(RpcServerListen);
    GET(RpcMgmtStopServerListening);
    GET(RpcMgmtWaitServerListen);
    GET(RpcMgmtInqStats);
    GET(RpcMgmtStatsVectorFree);
    GET(I_RpcGetCurrentCallHandle);
    GET(I_RpcNegotiateTransferSyntax);
    GET(I_RpcGetBuffer);
    GET(I_RpcReallocPipeBuffer);
    GET(I_RpcFreeBuffer);
    GET(I_RpcSendReceive);
    GET(I_RpcSend);
    GET(I_RpcReceive);
    GET(I_RpcBindingInqLocalClientPID);
    GET(I_RpcBindingIsClientLocal);
    GET(RpcCancelThreadEx);
    GET(RpcServerTestCancel);
    GET(RpcMgmtSetCancelTimeout);
    GET(RpcAsyncInitializeHandle);
    GET(RpcAsyncRegisterInfo);
    GET(I_RpcAsyncSetHandle);
    GET(RpcAsyncGetCallStatus);
    GET(RpcAsyncCompleteCall);
    GET(RpcAsyncCancelCall);
    __typeof__(&RpcAsyncCompleteCall) complete = (void *)GetProcAddress(rpc, "RpcCompleteAsyncCall");
    CHECK(complete);
    current = pI_RpcGetCurrentCallHandle;
    allocate = pI_RpcGetBuffer;
    get_pid = pI_RpcBindingInqLocalClientPID;
    get_local = pI_RpcBindingIsClientLocal;
    test_cancel = pRpcServerTestCancel;
    cancel = pRpcCancelThreadEx;
    status = pRpcAsyncGetCallStatus;
    CHECK(!current() && test_cancel(NULL) == RPC_S_NO_CALL_ACTIVE);
    CHECK(!pRpcMgmtSetCancelTimeout(0));
    CHECK(pRpcMgmtSetCancelTimeout(-2) == RPC_S_INVALID_TIMEOUT);
    CHECK(cancel(GetCurrentThread(), 0) == RPC_S_NO_CALL_ACTIVE);

    RPC_DISPATCH_FUNCTION methods[] = {dispatch};
    RPC_DISPATCH_TABLE table = {1, methods, 0};
    RPC_SERVER_INTERFACE spec = {
        .Length = sizeof(spec), .InterfaceId = {{.Data1=0x55abcd01}, {1, 0}},
        .TransferSyntax = {{0x8a885d04, 0x1ceb, 0x11c9, {0x9f,0xe8,8,0,0x2b,0x10,0x48,0x60}}, {2,0}},
        .DispatchTable = &table, .DefaultManagerEpv = (RPC_MGR_EPV *)methods,
    };
    CHECK(!pRpcServerUseProtseqEpA((RPC_CSTR)"ncalrpc", 3, (RPC_CSTR)"exchange", NULL));
    CHECK(!pRpcServerRegisterIf(&spec, NULL, NULL));
    RPC_BINDING_VECTOR *v = NULL;
    CHECK(!pRpcServerInqBindings(&v) && v && v->Count == 1);
    RPC_MESSAGE m = {.Handle=v->BindingH[0], .DataRepresentation=0x10,
                     .BufferLength=4, .ProcNum=RPC_FLAGS_VALID_BIT, .RpcInterfaceInformation=&spec};
    CHECK(allocate(&m) == RPC_S_SERVER_UNAVAILABLE && !m.Buffer);
    CHECK(!pRpcServerListen(1, 3, TRUE));
    CHECK(!pI_RpcNegotiateTransferSyntax(&m) && !m.Buffer && m.ReservedForRuntime);
    CHECK(!allocate(&m) && m.Buffer);
    *(unsigned *)m.Buffer = 9;
    CHECK(!pI_RpcReallocPipeBuffer(&m, 16) && *(unsigned *)m.Buffer == 9);
    m.BufferLength = 4;
    RPC_MESSAGE copied = m;
    CHECK(pI_RpcFreeBuffer(&copied) == RPC_S_INVALID_BINDING && copied.Buffer == m.Buffer);
    CHECK(!pI_RpcSendReceive(&m) && calls == 1 && !current());
    CHECK(m.BufferLength == 8 && *(uint64_t *)m.Buffer == 84);
    CHECK(pI_RpcReceive(&m, 0) == RPC_S_NO_CALL_ACTIVE);
    m.BufferLength = 4;
    m.ProcNum = 2;
    CHECK(pI_RpcSendReceive(&m) == RPC_S_PROCNUM_OUT_OF_RANGE && calls == 1);
    m.ProcNum = 0;
    *(unsigned *)m.Buffer = 77;
    CHECK(pI_RpcSendReceive(&m) == RPC_S_CALL_CANCELLED && calls == 2 && !current());
    *(unsigned *)m.Buffer = 23;
    RPC_ASYNC_STATE state = {0};
    CHECK(status(&state) == RPC_S_INVALID_ASYNC_HANDLE);
    CHECK(!pRpcAsyncInitializeHandle(&state, sizeof(state)));
    HANDLE event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(event);
    state.NotificationType = RpcNotificationTypeEvent;
    state.u.hEvent = event;
    CHECK(!pI_RpcAsyncSetHandle(&m, &state));
    CHECK(status(&state) == RPC_S_ASYNC_CALL_PENDING);
    CHECK(complete(&state, NULL) == RPC_S_ASYNC_CALL_PENDING);
    CHECK(!pI_RpcSend(&m) && calls == 3);
    CHECK(WaitForSingleObject(event, 0) == WAIT_OBJECT_0);
    CHECK(status(&state) == RPC_S_OK && state.Event == RpcCallComplete);
    CHECK(!pRpcAsyncCompleteCall(&state, NULL));
    CHECK(status(&state) == RPC_S_INVALID_ASYNC_HANDLE);
    CHECK(m.BufferLength == 8 && *(uint64_t *)m.Buffer == 532);
    m.BufferLength = 4;
    CHECK(!pI_RpcAsyncSetHandle(&m, &state));
    state.NotificationType = RpcNotificationTypeCallback;
    state.u.NotificationRoutine = notification;
    CHECK(!pRpcAsyncRegisterInfo(&state));
    CHECK(!pRpcAsyncCancelCall(&state, TRUE));
    CHECK(!pI_RpcSend(&m) && calls == 3 && notified == 1);
    CHECK(complete(&state, NULL) == RPC_S_CALL_CANCELLED);
    // Three calls reached dispatch. The in-flight cancellation produced
    // no reply. The pre-cancelled request never reached dispatch.
    RPC_STATS_VECTOR *stats = NULL;
    CHECK(!pRpcMgmtInqStats(NULL, &stats) && stats && stats->Count == 4);
    CHECK(stats->Stats[0] == 3 && stats->Stats[1] == 3);
    CHECK(stats->Stats[2] == 5 && stats->Stats[3] == 5);
    CHECK(!pRpcMgmtStatsVectorFree(&stats) && !stats);
    finish=pRpcAsyncCompleteCall;
    m.BufferLength=4;
    *(unsigned *)m.Buffer=31;
    state.NotificationType=RpcNotificationTypeApc;
    state.u.APC.NotificationRoutine=alert;
    state.u.APC.hThread=event;
    CHECK(pI_RpcAsyncSetHandle(&m,&state)==RPC_S_INVALID_ARG && !state.RuntimeInfo);
    state.u.APC.hThread=GetCurrentThread();
    CHECK(!pI_RpcAsyncSetHandle(&m,&state) && !pI_RpcSend(&m) && calls==4);
    CHECK(!apcs && !SleepEx(0,FALSE) && !apcs);
    CHECK(SleepEx(0,TRUE)==WAIT_IO_COMPLETION && apcs==1);
    CHECK(status(&state)==RPC_S_INVALID_ASYNC_HANDLE && m.BufferLength==8 && *(uint64_t *)m.Buffer==964);
    CHECK(CloseHandle(event));
    CHECK(!pI_RpcFreeBuffer(&m) && !m.Buffer && !m.ReservedForRuntime);
    // The successful APC call adds one request and one reply.
    CHECK(!pRpcMgmtInqStats(NULL, &stats) && stats && stats->Count == 4);
    CHECK(stats->Stats[0] == 4 && stats->Stats[1] == 4);
    CHECK(stats->Stats[2] == 7 && stats->Stats[3] == 7);
    CHECK(!pRpcMgmtStatsVectorFree(&stats));
    CHECK(!pRpcServerUnregisterIf(&spec, NULL, FALSE));
    CHECK(!pRpcMgmtStopServerListening(NULL));
    CHECK(!pRpcMgmtWaitServerListen());
    CHECK(!pRpcBindingVectorFree(&v));
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_transport");
    return 0;
}
