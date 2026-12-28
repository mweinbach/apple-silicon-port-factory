#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mapix.h>
#include <mapiutil.h>
#define LOAD(fn,mod,key) __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(mod,key); CHECK(p##fn)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE api=LoadLibraryA("mapi32.dll"), stub=LoadLibraryA("mapistub.dll");
    CHECK(api && stub);
    LOAD(MAPIAllocateBuffer,api,"MAPIAllocateBuffer");
    LOAD(MAPIAllocateMore,api,"MAPIAllocateMore");
    LOAD(MAPIFreeBuffer,api,"MAPIFreeBuffer");
    LOAD(CreateIProp,stub,"CreateIProp@24");
    LOAD(HrSetOneProp,api,"HrSetOneProp@8");
    LOAD(HrGetOneProp,api,"HrGetOneProp@12");
    LOAD(RTFSync,stub,MAKEINTRESOURCEA(183));
    CHECK((void *)pRTFSync==(void *)GetProcAddress(stub,"RTFSync"));
    LPPROPDATA data=NULL;
    CHECK(!pCreateIProp(NULL,pMAPIAllocateBuffer,pMAPIAllocateMore,pMAPIFreeBuffer,NULL,&data) && data);
    BOOL changed=42;
    CHECK(FAILED(pRTFSync((LPMESSAGE)data,0,&changed)) && changed==42);
    CHECK(FAILED(pRTFSync((LPMESSAGE)data,RTF_SYNC_BODY_CHANGED,&changed)) && changed==42);
    SPropValue text={0};
    text.ulPropTag=0x1000001f;
    text.Value.lpszW=L"abc{xyz}\r\n\u263a";
    CHECK(!pHrSetOneProp((LPMAPIPROP)data,&text));
    CHECK(!pRTFSync((LPMESSAGE)data,RTF_SYNC_BODY_CHANGED,&changed) && changed==TRUE);
    CHECK(!pRTFSync((LPMESSAGE)data,RTF_SYNC_BODY_CHANGED,&changed) && changed==FALSE);
    LPSPropValue compressed=NULL;
    CHECK(!pHrGetOneProp((LPMAPIPROP)data,0x10090102,&compressed) && compressed);
    SBinary raw=compressed->Value.bin;
    CHECK(raw.cb>32 && !memcmp(raw.lpb+8,"MELA",4));
    CHECK(!memcmp(raw.lpb+16,"{\\rtf1",6));
    CHECK(!pMAPIFreeBuffer(compressed));
    text.Value.lpszW=L"different";
    CHECK(!pHrSetOneProp((LPMAPIPROP)data,&text));
    CHECK(!pRTFSync((LPMESSAGE)data,RTF_SYNC_RTF_CHANGED,&changed) && changed==TRUE);
    LPSPropValue restored=NULL;
    CHECK(!pHrGetOneProp((LPMAPIPROP)data,text.ulPropTag,&restored));
    CHECK(restored && !memcmp(restored->Value.lpszW,L"abc{xyz}\r\n\u263a",24));
    CHECK(!pMAPIFreeBuffer(restored));
    CHECK(!data->lpVtbl->Release(data));
    puts("PASS data_mapi_rtf");
    return 0;
}
