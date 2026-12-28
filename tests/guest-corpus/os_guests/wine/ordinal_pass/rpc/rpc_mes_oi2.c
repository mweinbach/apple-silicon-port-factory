// Oi2 Win64 procedure serialization on fixed MIDL buffers.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <midles.h>
#define GET(f) __typeof__(&f) p##f = (void *)GetProcAddress(rpc, #f); CHECK(p##f)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc=LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    GET(MesEncodeFixedBufferHandleCreate);
    GET(MesDecodeBufferHandleCreate);
    GET(MesInqProcEncodingId);
    GET(NdrMesProcEncodeDecode2);
    GET(MesHandleFree);
    RPC_CLIENT_INTERFACE spec={
        .Length=sizeof(spec), .InterfaceId={{.Data1=0x44332211},{1,4}},
        .TransferSyntax={{0x8a885d04,0x1ceb,0x11c9,{0x9f,0xe8,8,0,0x2b,0x10,0x48,0x60}},{2,0}}
    };
    MIDL_STUB_DESC desc={.RpcInterfaceInformation=&spec,.Version=0x50002};
    static const unsigned char scalar[]={
        0x32,0x40,13,0,16,0,8,0,8,0,4,2,
        0x48,0,0,0,11,0, 0x70,0,8,0,11,0
    };
    static const unsigned char refs[]={
        0,0x40,14,0,24,0,0x32,0,0,0,8,0,8,0,0,2,
        0x58,1,8,0,9,0, 0x58,1,16,0,9,0
    };
    uint64_t wire[18];
    memset(wire,0xcc,sizeof(wire));
    ULONG n=0,proc=0;
    RPC_SYNTAX_IDENTIFIER id={0};
    handle_t h=NULL;
    CHECK(!pMesEncodeFixedBufferHandleCreate((char *)wire,sizeof(wire),&n,&h));
    uint64_t value=UINT64_C(0xf012345676543210);
    CHECK(!pNdrMesProcEncodeDecode2(h,&desc,scalar,value).Simple);
    CHECK(n==64 && wire[7]==value);
    CHECK(!pMesInqProcEncodingId(h,&id,&proc) && proc==13 && id.SyntaxGUID.Data1==0x44332211);
    ULONG a=0xabcdef01,b=0x12345678;
    CHECK(!pNdrMesProcEncodeDecode2(h,&desc,refs,h,&a,&b).Simple);
    CHECK(n==128 && wire[15]==UINT64_C(0x12345678abcdef01) && wire[16]==UINT64_C(0xcccccccccccccccc));
    CHECK(!pMesHandleFree(h));
    CHECK(!pMesDecodeBufferHandleCreate((char *)wire,n,&h));
    CHECK((uint64_t)pNdrMesProcEncodeDecode2(h,&desc,scalar,UINT64_C(0)).Simple==value);
    a=0;b=0;
    CHECK(!pNdrMesProcEncodeDecode2(h,&desc,refs,h,&a,&b).Simple);
    CHECK(a==0xabcdef01 && b==0x12345678);
    CHECK(!pMesHandleFree(h));
    puts("PASS rpc_mes_oi2");
    return 0;
}
