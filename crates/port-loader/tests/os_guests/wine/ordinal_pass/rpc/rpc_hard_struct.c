// NDR32 FC_HARD_STRUCT wire prefix, enum check, tail union and end padding.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#define GET(kind,f) kind f=(kind)(void *)GetProcAddress(rpc,#f); CHECK(f)
typedef void (WINAPI *Sizer)(PMIDL_STUB_MESSAGE,unsigned char *,PFORMAT_STRING);
typedef ULONG (WINAPI *Memory)(PMIDL_STUB_MESSAGE,PFORMAT_STRING);
typedef unsigned char *(WINAPI *Writer)(PMIDL_STUB_MESSAGE,unsigned char *,PFORMAT_STRING);
typedef unsigned char *(WINAPI *Reader)(PMIDL_STUB_MESSAGE,unsigned char **,PFORMAT_STRING,unsigned char);
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc=LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    GET(Sizer,NdrHardStructBufferSize);
    GET(Memory,NdrHardStructMemorySize);
    GET(Writer,NdrHardStructMarshall);
    GET(Reader,NdrHardStructUnmarshall);
    GET(Sizer,NdrHardStructFree);
    static const unsigned char flat[]={
         0xb1,3,12,0,0,0,0,0,0,0,9,0,0,0,0,0,13,8,1,0x5b
    };
    static const unsigned char trailing[]={
         0xb1,3,16,0,0,0,0,0,0xff,0xff,8,0,8,0,10,0,
         8,8,0x4c,0,4,0,0x5c,0x5b,
         0x2a,0x48,4,0,1,0,7,0,0,0,8,0x80,0xff,0xff
    };
    for (unsigned i=0;i<2;i++) {
        uint64_t wire[4];
        memset(wire,0xaa,sizeof(wire));
        unsigned char *base=(void *)wire;
        PFORMAT_STRING fmt=i?trailing:flat;
        ULONG input[]={17,0x43210000,7,0xfedcba98};
        ULONG output[5];
        memset(output,0x77,sizeof(output));
        unsigned char *out=(void*)output;
        MIDL_STUB_MESSAGE stub={
            .Buffer=base+1, .BufferStart=base, .BufferEnd=base+sizeof(wire),
            .BufferLength=1, .MemorySize=2
        };
        NdrHardStructBufferSize(&stub,(void *)input,fmt);
        unsigned bytes=i?20:13;
        CHECK(stub.BufferLength==bytes && stub.Buffer==base+1);
        CHECK(!NdrHardStructMarshall(&stub,(void *)input,fmt));
        CHECK(stub.Buffer==base+bytes && base[bytes]==0xaa && base[0]==0xaa);
        CHECK(!memcmp(base+4,input,bytes-4));
        stub.Buffer=base+1;
        CHECK(NdrHardStructMemorySize(&stub,fmt)==(i?16:12));
        CHECK(stub.MemorySize==(i?18:14) && stub.Buffer==base+bytes);
        stub.Buffer=base+1;
        CHECK(!NdrHardStructUnmarshall(&stub,&out,fmt,0));
        CHECK(out==(void *)output && !memcmp(out,input,bytes-4));
        CHECK(out[bytes-4]==0x77 && stub.Buffer==base+bytes);
        NdrHardStructFree(&stub,out,fmt);
    }
    puts("PASS rpc_hard_struct");
    return 0;
}
