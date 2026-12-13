// Win64 attribute versions and per-association identity from a live RPC call.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcasync.h>
#include <stddef.h>
#define GET(f) __typeof__(&f) p##f = (void *)GetProcAddress(rpc, #f); CHECK(p##f)
_Static_assert(sizeof(RPC_CALL_ATTRIBUTES_V1_W) == 56, "V1");
_Static_assert(sizeof(RPC_CALL_ATTRIBUTES_V2_A) == 112, "V2");
_Static_assert(offsetof(RPC_CALL_ATTRIBUTES_V2_A, InterfaceUuid) == 92, "V2 iid");
static __typeof__(&RpcServerInqCallAttributesA) attrs;
static __typeof__(&RpcServerInqCallAttributesW) wide;
static __typeof__(&I_RpcBindingInqConnId) connection;
static __typeof__(&I_RpcGetBuffer) allocate;
static __typeof__(&I_RpcServerInqLocalConnAddress) address;
static __typeof__(&I_RpcGetExtendedError) extended;
static __typeof__(&RpcErrorAddRecord) add_record;
static __typeof__(&RpcCancelThreadEx) cancel;
static __typeof__(&I_RpcBindingInqWireIdForSnego) wire_id;
static unsigned calls;
static void *association;
static void __RPC_STUB dispatch(PRPC_MESSAGE m) {
    unsigned char wire=0x7e;
    if (wire_id(m->Handle,&wire)!=RPC_S_BINDING_HAS_NO_AUTH || wire!=0x7e) return;
    RPC_CALL_ATTRIBUTES_V1_W v1 = {.Version=1, .Flags=RPC_QUERY_SERVER_PRINCIPAL_NAME,
                                    .AuthenticationService=0xcafe};
    v1.ServerPrincipalNameBufferLength=2;
    if (wide(NULL, &v1) != RPC_S_INVALID_ARG || v1.AuthenticationService != 0xcafe) return;
    WCHAR untouched=0x77;
    v1.ServerPrincipalName=&untouched;
    if (wide(NULL, &v1) || v1.ServerPrincipalNameBufferLength || untouched!=0x77) return;
    v1.Flags = 0;
    if (wide(m->Handle, &v1) || v1.AuthenticationLevel != RPC_C_AUTHN_LEVEL_NONE
        || v1.AuthenticationService != RPC_C_AUTHN_NONE || v1.NullSession) return;
    RPC_CALL_ATTRIBUTES_V2_A v2 = {.Version=2, .Flags=0x70};
    if (attrs(NULL, &v2) || v2.IsClientLocal != rcclLocal
        || v2.ClientPID != (HANDLE)(ULONG_PTR)GetCurrentProcessId() || v2.OpNum != m->ProcNum
        || v2.ProtocolSequence != 3 || v2.InterfaceUuid.Data1 != 0x11ccbb33
        || v2.CallStatus || v2.CallType != rctNormal) return;
    ULONG len=0, kind=0xfeed;
    if (address(NULL, NULL, &len, &kind) != RPC_S_CANNOT_SUPPORT || kind != 0xfeed) return;
    void *id=NULL;
    int first=-1;
    if (connection(m->Handle,&id,&first) || !id || first != !calls || (calls && id != association)) return;
    association=id;
    RPC_EXTENDED_ERROR_INFO info={.Version=RPC_EEINFO_VERSION,.Status=42};
    if (extended() || add_record(&info) || extended()!=42) return;
    if (*(unsigned *)m->Buffer==99) {
        cancel(GetCurrentThread(),0);
        return;
    }
    m->BufferLength=4;
    if (!allocate(m)) *(unsigned *)m->Buffer=++calls;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    GET(RpcErrorAddRecord);
    GET(RpcErrorClearInformation);
    GET(I_RpcTurnOnEEInfoPropagation);
    GET(I_RpcGetExtendedError);
    GET(I_RpcBindingInqWireIdForSnego);
    wire_id=pI_RpcBindingInqWireIdForSnego;
    GET(RpcCancelThreadEx);
    GET(RpcServerInqCallAttributesA);
    GET(RpcServerInqCallAttributesW);
    GET(I_RpcBindingInqConnId);
    GET(I_RpcGetBuffer);
    GET(I_RpcSendReceive);
    GET(I_RpcFreeBuffer);
    GET(I_RpcServerInqLocalConnAddress);
    GET(I_RpcIfInqTransferSyntaxes);
    GET(RpcMgmtInqDefaultProtectLevel);
    GET(RpcServerUseProtseqEpA);
    GET(RpcServerRegisterIf);
    GET(RpcServerListen);
    GET(RpcServerInqBindings);
    GET(RpcBindingVectorFree);
    GET(RpcMgmtStopServerListening);
    GET(RpcServerUnregisterIf);
    attrs=pRpcServerInqCallAttributesA; wide=pRpcServerInqCallAttributesW;
    connection=pI_RpcBindingInqConnId; allocate=pI_RpcGetBuffer; address=pI_RpcServerInqLocalConnAddress;
    extended=pI_RpcGetExtendedError;
    add_record=pRpcErrorAddRecord;
    cancel=pRpcCancelThreadEx;
    CHECK(!pI_RpcTurnOnEEInfoPropagation());
    RPC_EXTENDED_ERROR_INFO info={.Version=RPC_EEINFO_VERSION,.Status=21};
    CHECK(!add_record(&info) && extended()==21);
    CHECK(attrs(NULL, NULL) == RPC_S_NO_CALL_ACTIVE);
    ULONG level=12;
    CHECK(!pRpcMgmtInqDefaultProtectLevel(RPC_C_AUTHN_WINNT, &level));
    CHECK(level == RPC_C_PROTECT_LEVEL_CONNECT);
    RPC_DISPATCH_FUNCTION methods[]={dispatch};
    RPC_DISPATCH_TABLE table={1,methods,0};
    RPC_SERVER_INTERFACE spec = {
        .Length=sizeof(spec), .InterfaceId = {{.Data1=0x11ccbb33},{1,0}},
        .TransferSyntax={{0x8a885d04,0x1ceb,0x11c9,{0x9f,0xe8,8,0,0x2b,0x10,0x48,0x60}},{2,0}},
        .DispatchTable=&table, .DefaultManagerEpv=(RPC_MGR_EPV *)methods
    };
    RPC_TRANSFER_SYNTAX syntax;
    unsigned n=0;
    CHECK(!pI_RpcIfInqTransferSyntaxes(&spec,&syntax,1,&n) && n==1
        && syntax.Uuid.Data1==0x8a885d04 && syntax.VersMajor==2);
    CHECK(!pRpcServerUseProtseqEpA((RPC_CSTR)"ncalrpc",2,(RPC_CSTR)"attr",NULL));
    CHECK(!pRpcServerRegisterIf(&spec,NULL,NULL) && !pRpcServerListen(1,2,TRUE));
    RPC_BINDING_VECTOR *v=NULL;
    CHECK(!pRpcServerInqBindings(&v) && v && v->Count==1);
    for (unsigned i=1;i<=3;i++) {
        RPC_MESSAGE m={.Handle=v->BindingH[0],.BufferLength=4,.DataRepresentation=0x10,
                       .RpcInterfaceInformation=&spec};
        CHECK(!allocate(&m));
        *(unsigned *)m.Buffer=i==3?99:0;
        if (i<3) {
            CHECK(!pI_RpcSendReceive(&m) && m.BufferLength==4 && *(unsigned *)m.Buffer==i);
            CHECK(extended()==21);
        } else {
            CHECK(pI_RpcSendReceive(&m)==RPC_S_CALL_CANCELLED && extended()==42);
        }
        CHECK(!pI_RpcFreeBuffer(&m));
    }
    pRpcErrorClearInformation();
    CHECK(!extended());
    CHECK(!pRpcBindingVectorFree(&v));
    CHECK(!pRpcMgmtStopServerListening(NULL) && !pRpcServerUnregisterIf(&spec,NULL,TRUE));
    puts("PASS rpc_call_attributes");
    return 0;
}
