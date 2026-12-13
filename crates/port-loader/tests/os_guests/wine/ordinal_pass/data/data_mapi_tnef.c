#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objidl.h>
#include <mapix.h>
#include <mapiutil.h>
#include <tnef.h>
#define LOAD(fn,mod,key) __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(mod,key); CHECK(p##fn)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE api=LoadLibraryA("mapi32.dll"), stub=LoadLibraryA("mapistub.dll"), ole=LoadLibraryA("ole32.dll");
    CHECK(api && stub && ole);
    LOAD(CreateStreamOnHGlobal,ole,"CreateStreamOnHGlobal");
    LOAD(MAPIAllocateBuffer,api,"MAPIAllocateBuffer");
    LOAD(MAPIAllocateMore,api,"MAPIAllocateMore");
    LOAD(MAPIFreeBuffer,api,"MAPIFreeBuffer");
    LOAD(CreateIProp,stub,"CreateIProp@24");
    LOAD(HrGetOneProp,api,"HrGetOneProp@12");
    LOAD(GetTnefStreamCodepage,api,MAKEINTRESOURCEA(153));
    LOAD(OpenTnefStream,api,"OpenTnefStream");
    LOAD(OpenTnefStreamEx,stub,MAKEINTRESOURCEA(151));
    CHECK((void *)pGetTnefStreamCodepage==(void *)GetProcAddress(api,"GetTnefStreamCodepage"));
    CHECK((void *)pOpenTnefStream==(void *)GetProcAddress(api,MAKEINTRESOURCEA(149)));
    CHECK((void *)pOpenTnefStreamEx==(void *)GetProcAddress(stub,"OpenTnefStreamEx"));
    IStream *stream=NULL;
    CHECK(!pCreateStreamOnHGlobal(NULL,TRUE,&stream) && stream);
    ULONG cp=0xcccccccc,sub=0xaaaaaaaa;
    CHECK(FAILED(pGetTnefStreamCodepage(stream,&cp,&sub)) && cp==0xcccccccc && sub==0xaaaaaaaa);

    // The message-level property methods used here are inherited IMAPIProp slots.
    LPPROPDATA data=NULL;
    CHECK(!pCreateIProp(NULL,pMAPIAllocateBuffer,pMAPIAllocateMore,pMAPIFreeBuffer,NULL,&data) && data);
    LPITNEF encoder=NULL;
    CHECK(FAILED(pOpenTnefStream(NULL,stream,"bad:name",TNEF_ENCODE,(LPMESSAGE)data,7,&encoder)) && !encoder);
    CHECK(!pOpenTnefStream(NULL,stream,"message.dat",TNEF_ENCODE|TNEF_PURE,(LPMESSAGE)data,0x1234,&encoder) && encoder);
    SPropValue props[2]={{0}};
    props[0].ulPropTag=0x0037001e;
    props[0].Value.lpszA="message subject";
    props[1].ulPropTag=0x0e070003;
    props[1].Value.l=0x123456;
    CHECK(!encoder->lpVtbl->SetProps(encoder,0,0,2,props));
    WORD key=0;
    CHECK(!encoder->lpVtbl->Finish(encoder,0,&key,NULL) && key==0x1234);
    CHECK(!encoder->lpVtbl->Release(encoder));
    ULARGE_INTEGER end={0},after={0};
    LARGE_INTEGER zero={0};
    CHECK(!IStream_Seek(stream,zero,STREAM_SEEK_CUR,&end) && end.QuadPart>40);
    CHECK(!pGetTnefStreamCodepage(stream,&cp,&sub) && cp==1252 && !sub);
    CHECK(!IStream_Seek(stream,zero,STREAM_SEEK_CUR,&after) && end.QuadPart==after.QuadPart);
    CHECK(!IStream_Seek(stream,zero,STREAM_SEEK_SET,NULL));
    LPITNEF decoder=NULL;
    CHECK(!pOpenTnefStream(NULL,stream,NULL,TNEF_DECODE,(LPMESSAGE)data,0,&decoder) && decoder);
    CHECK(!decoder->lpVtbl->ExtractProps(decoder,TNEF_PROP_EXCLUDE,NULL,NULL));
    key=0;
    CHECK(!decoder->lpVtbl->Finish(decoder,0,&key,NULL) && key==0x1234);
    CHECK(!decoder->lpVtbl->Release(decoder));
    LPSPropValue value=NULL;
    CHECK(!pHrGetOneProp((LPMAPIPROP)data,0x0037001e,&value));
    CHECK(value && !strcmp(value->Value.lpszA,"message subject"));
    CHECK(!pMAPIFreeBuffer(value));
    CHECK(!pHrGetOneProp((LPMAPIPROP)data,0x0e070003,&value));
    CHECK(value && value->Value.l==0x123456);
    CHECK(!pMAPIFreeBuffer(value));
    CHECK(!data->lpVtbl->Release(data));
    CHECK(!IStream_Release(stream));
    puts("PASS data_mapi_tnef");
    return 0;
}
