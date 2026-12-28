#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objidl.h>
#include <mapix.h>
#include <mapiutil.h>
#include <imessage.h>
#define LOAD(fn,mod,key) __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(mod,key); CHECK(p##fn)
static ULONG closed;
static void WINAPI on_release(ULONG token,LPMESSAGE object) {
    if (object && token==0x12345678) ++closed;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE api=LoadLibraryA("mapi32.dll"), stub=LoadLibraryA("mapistub.dll"), ole=LoadLibraryA("ole32.dll");
    CHECK(api && stub && ole);
    LOAD(CreateILockBytesOnHGlobal,ole,"CreateILockBytesOnHGlobal");
    LOAD(StgCreateDocfileOnILockBytes,ole,"StgCreateDocfileOnILockBytes");
    LOAD(MAPIAllocateBuffer,api,"MAPIAllocateBuffer");
    LOAD(MAPIAllocateMore,api,"MAPIAllocateMore");
    LOAD(MAPIFreeBuffer,api,"MAPIFreeBuffer");
    LOAD(HrGetOneProp,api,"HrGetOneProp@12");
    LOAD(OpenIMsgSession,api,MAKEINTRESOURCEA(196));
    LOAD(CloseIMsgSession,stub,"CloseIMsgSession@4");
    LOAD(OpenIMsgOnIStg,stub,"OpenIMsgOnIStg@44");
    LOAD(GetAttribIMsgOnIStg,api,MAKEINTRESOURCEA(200));
    LOAD(SetAttribIMsgOnIStg,stub,MAKEINTRESOURCEA(199));
    LOAD(MapStorageSCode,api,"MapStorageSCode@4");
    CHECK((void *)pOpenIMsgOnIStg==(void *)GetProcAddress(stub,MAKEINTRESOURCEA(198)));
    CHECK(!GetProcAddress(api,"OpenIMsgSession"));
    CHECK(pMapStorageSCode(STG_E_FILENOTFOUND)==MAPI_E_NOT_FOUND);
    LPMALLOC (WINAPI *get_malloc)(void)=(void *)GetProcAddress(api,"MAPIGetDefaultMalloc@0");
    CHECK(get_malloc);
    LPMALLOC alloc=get_malloc();
    CHECK(alloc);
    LPMSGSESS session=(LPMSGSESS)(ULONG_PTR)0x1234;
    CHECK(FAILED(pOpenIMsgSession(NULL,0,&session)) && (ULONG_PTR)session==0x1234);
    CHECK(!pOpenIMsgSession(alloc,MAPI_UNICODE,&session) && session);
    ILockBytes *bytes=NULL;
    IStorage *storage=NULL;
    CHECK(!pCreateILockBytesOnHGlobal(NULL,TRUE,&bytes));
    CHECK(!pStgCreateDocfileOnILockBytes(bytes,STGM_CREATE|STGM_SHARE_EXCLUSIVE|STGM_READWRITE|STGM_TRANSACTED,0,&storage));
    LPMESSAGE msg=NULL;
    CHECK(!pOpenIMsgOnIStg(session,pMAPIAllocateBuffer,pMAPIAllocateMore,pMAPIFreeBuffer,alloc,NULL,
                            storage,on_release,0x12345678,0,&msg) && msg);
    SPropValue prop={0};
    prop.ulPropTag=0x0037001f;
    prop.Value.lpszW=L"local";
    CHECK(!msg->lpVtbl->SetProps(msg,1,&prop,NULL));
    SizedSPropTagArray(2,tags)={2,{0x0037001f,0x1000001f}};
    SizedSPropAttrArray(2,wanted)={2,{PROPATTR_READABLE,PROPATTR_READABLE}};
    LPSPropProblemArray problems=NULL;
    CHECK(!pSetAttribIMsgOnIStg(msg,(LPSPropTagArray)&tags,(LPSPropAttrArray)&wanted,&problems));
    CHECK(problems && problems->cProblem==1 && problems->aProblem[0].ulIndex==1);
    CHECK(!pMAPIFreeBuffer(problems));
    CHECK(!msg->lpVtbl->SaveChanges(msg,KEEP_OPEN_READWRITE));
    CHECK(!msg->lpVtbl->Release(msg) && closed==1);
    // Inspect the actual MS-OXMSG string stream (no terminating WCHAR).
    IStream *text=NULL;
    CHECK(!IStorage_OpenStream(storage,L"__substg1.0_0037001F",NULL,STGM_SHARE_EXCLUSIVE|STGM_READ,0,&text));
    WCHAR word[6]={0};
    ULONG n=0;
    CHECK(SUCCEEDED(IStream_Read(text,word,sizeof(word),&n)) && n==10 && !memcmp(word,L"local",10));
    CHECK(!IStream_Release(text));
    msg=NULL;
    CHECK(!pOpenIMsgOnIStg(session,pMAPIAllocateBuffer,pMAPIAllocateMore,pMAPIFreeBuffer,alloc,NULL,
                            storage,NULL,0,IMSG_NO_ISTG_COMMIT,&msg) && msg);
    LPSPropAttrArray attrs=NULL;
    CHECK(!pGetAttribIMsgOnIStg(msg,(LPSPropTagArray)&tags,&attrs) && attrs);
    CHECK(attrs->cValues==2 && attrs->aPropAttr[0]==PROPATTR_READABLE && ((ULONG *)attrs)[2]==PROPATTR_NOT_PRESENT);
    CHECK(!pMAPIFreeBuffer(attrs));
    LPSPropValue read=NULL;
    CHECK(!pHrGetOneProp((LPMAPIPROP)msg,prop.ulPropTag,&read) && read);
    CHECK(!memcmp(read->Value.lpszW,L"local",12) && !pMAPIFreeBuffer(read));
    pCloseIMsgSession(session);
    CHECK(FAILED(msg->lpVtbl->SaveChanges(msg,0)));
    CHECK(!msg->lpVtbl->Release(msg));
    IStorage_Release(storage);
    ILockBytes_Release(bytes);
    IMalloc_Release(alloc);
    puts("PASS data_mapi_message");
    return 0;
}
