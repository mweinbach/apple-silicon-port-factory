// Internal RPC synchronization, address notifications and connection defaults.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#define GET(f) __typeof__(&f) p##f = (void *)GetProcAddress(rpc, #f); CHECK(p##f)
static unsigned callbacks;
static void WINAPI changed(void *arg) {
    (void)arg;
    ++callbacks;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc=LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    GET(I_RpcRequestMutex);
    GET(I_RpcClearMutex);
    GET(I_RpcDeleteMutex);
    GET(I_RpcConnectionInqSockBuffSize);
    GET(I_RpcConnectionSetSockBuffSize);
    GET(I_RpcServerSetAddressChangeFn);
    GET(I_RpcServerInqAddressChangeFn);
    unsigned char raw[10]={0};
    I_RPC_MUTEX *slot=(void*)(raw+1),id;
    pI_RpcRequestMutex(slot);
    memcpy(&id,raw+1,sizeof(id));
    CHECK(id && !raw[0] && !raw[9]);
    pI_RpcRequestMutex(slot);
    CHECK(!memcmp(&id,raw+1,sizeof(id)));
    pI_RpcClearMutex(id);
    pI_RpcClearMutex(id);
    pI_RpcDeleteMutex(id);
    ULONG recv=1,send=2;
    CHECK(!pI_RpcConnectionSetSockBuffSize(8192,4096));
    CHECK(pI_RpcConnectionInqSockBuffSize(&recv,&recv)==RPC_S_INVALID_ARG && recv==1);
    CHECK(!pI_RpcConnectionInqSockBuffSize(&recv,&send) && recv==8192 && send==4096);
    CHECK(!pI_RpcConnectionSetSockBuffSize(0,0));
    CHECK(!pI_RpcServerSetAddressChangeFn(changed));
    CHECK(pI_RpcServerInqAddressChangeFn()==changed);
    CHECK(pI_RpcServerSetAddressChangeFn((RPC_ADDRESS_CHANGE_FN *)&recv)==RPC_S_INVALID_ARG);
    CHECK(pI_RpcServerInqAddressChangeFn()==changed);
    CHECK(!pI_RpcServerSetAddressChangeFn(NULL) && !pI_RpcServerInqAddressChangeFn());
    CHECK(!callbacks);
    puts("PASS rpc_mutex");
    return 0;
}
