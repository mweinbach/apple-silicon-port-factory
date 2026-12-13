// Public subject-name formatting only. No real certificate or private material.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <wincrypt.h>
#include <rpcssl.h>
#include <authz.h>
#include <rpcasync.h>
#define GET(f) __typeof__(&f) p##f=(void*)GetProcAddress(rpc,#f); CHECK(p##f)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc=LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    GET(RpcCertGeneratePrincipalNameA);
    GET(RpcCertGeneratePrincipalNameW);
    GET(RpcStringFreeA);
    GET(RpcStringFreeW);
    BYTE name[]={
        0x30,37,0x31,12,0x30,10,6,3,0x55,4,3,0x0c,3,'a','\\','b',
        0x31,21,0x30,19,6,9,0x2a,0x86,0x48,0x86,0xf7,0x0d,1,9,1,
        0x16,6,'a','b','c','@','x','y'
    };
    CERT_INFO info={.Subject={sizeof(name),name}};
    CERT_CONTEXT ctx={.dwCertEncodingType=X509_ASN_ENCODING,.pCertInfo=&info};
    RPC_CSTR a=NULL;
    RPC_WSTR w=NULL;
    CHECK(!pRpcCertGeneratePrincipalNameA(&ctx,0,&a) && !strcmp((char*)a,"msstd:abc@xy"));
    CHECK(!pRpcStringFreeA(&a));
    name[sizeof(name)-3]='-';
    CHECK(!pRpcCertGeneratePrincipalNameW(&ctx,0,&w) && !wcscmp(w,L"msstd:a\\\\b"));
    CHECK(!pRpcStringFreeW(&w));
    w=(RPC_WSTR)(ULONG_PTR)7;
    CHECK(pRpcCertGeneratePrincipalNameW(&ctx,2,&w)==RPC_S_INVALID_ARG);
    CHECK(pRpcCertGeneratePrincipalNameW(&ctx,RPC_C_FULL_CERT_CHAIN,&w)==RPC_S_CANNOT_SUPPORT);
    info.Subject.cbData=0;
    CHECK(pRpcCertGeneratePrincipalNameW(&ctx,0,&w)==RPC_S_NO_PRINC_NAME && w==(RPC_WSTR)(ULONG_PTR)7);
    GET(RpcFreeAuthorizationContext);
    rpc=LoadLibraryW(L"authz.dll");
    CHECK(rpc);
    GET(AuthzInitializeResourceManager);
    GET(AuthzInitializeContextFromSid);
    GET(AuthzFreeResourceManager);
    AUTHZ_RESOURCE_MANAGER_HANDLE rm=NULL;
    AUTHZ_CLIENT_CONTEXT_HANDLE auth=NULL;
    LUID id={0};
    BYTE sid[]={1,1,0,0,0,0,0,1,0,0,0,0};
    CHECK(pAuthzInitializeResourceManager(AUTHZ_RM_FLAG_NO_AUDIT,NULL,NULL,NULL,NULL,&rm));
    CHECK(pAuthzInitializeContextFromSid(AUTHZ_SKIP_TOKEN_GROUPS,sid,rm,NULL,id,NULL,&auth));
    void *slot=auth;
    CHECK(!pRpcFreeAuthorizationContext(&slot) && !slot);
    slot=auth;
    CHECK(pRpcFreeAuthorizationContext(&slot)==RPC_S_INVALID_ARG && slot==auth);
    CHECK(pAuthzFreeResourceManager(rm));
    puts("PASS rpc_principal");
    return 0;
}
