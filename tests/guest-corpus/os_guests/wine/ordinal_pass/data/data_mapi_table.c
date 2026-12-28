#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mapix.h>
#include <mapiutil.h>
#define LOAD(fn,mod,key) __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(mod,key); CHECK(p##fn)
static unsigned calls;
static void WINAPI on_release(ULONG token,LPTABLEDATA data,LPMAPITABLE view) {
    if (data && view && token==0x7777) ++calls;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE api=LoadLibraryA("mapi32.dll"), stub=LoadLibraryA("mapistub.dll");
    CHECK(api && stub);
    LOAD(MAPIAllocateBuffer,api,"MAPIAllocateBuffer");
    LOAD(MAPIAllocateMore,api,"MAPIAllocateMore");
    LOAD(MAPIFreeBuffer,api,"MAPIFreeBuffer");
    LOAD(CreateTable,stub,MAKEINTRESOURCEA(61));
    LOAD(FreeProws,api,"FreeProws@4");
    LOAD(HrQueryAllRows,api,"HrQueryAllRows@24");
    LOAD(ScLocalPathFromUNC,stub,"ScLocalPathFromUNC@12");
    LOAD(ScUNCFromLocalPath,api,MAKEINTRESOURCEA(192));
    LOAD(HrComposeEID,api,"HrComposeEID@28");
    CHECK((void *)pCreateTable==(void *)GetProcAddress(stub,"CreateTable@36"));
    CHECK(!GetProcAddress(stub,"CreateTable"));
    char name[64]="unchanged";
    CHECK(pScLocalPathFromUNC("C:\\local",name,sizeof(name))==S_FALSE && !strcmp(name,"unchanged"));
    CHECK(pScUNCFromLocalPath("\\\\machine\\share",name,sizeof(name))==S_FALSE && !strcmp(name,"unchanged"));
    BYTE eid[20]={0,0,0,0,1,2,3,4};
    LPENTRYID copy=NULL;
    ULONG n=0;
    CHECK(!pHrComposeEID(NULL,0,NULL,sizeof(eid),(LPENTRYID)eid,&n,&copy));
    CHECK(n==sizeof(eid) && copy!=(LPENTRYID)eid && !memcmp(eid,copy,n));
    CHECK(!pMAPIFreeBuffer(copy));

    LPTABLEDATA data=NULL;
    SizedSPropTagArray(2,cols)={2,{0x30000003,0x3001001e}};
    const ULONG id=cols.aulPropTag[0];
    CHECK(pCreateTable(NULL,pMAPIAllocateBuffer,pMAPIAllocateMore,pMAPIFreeBuffer,NULL,TBLTYPE_DYNAMIC,
                       0x30030003,(LPSPropTagArray)&cols,&data)==MAPI_E_BAD_COLUMN && !data);
    CHECK(!pCreateTable(NULL,pMAPIAllocateBuffer,pMAPIAllocateMore,pMAPIFreeBuffer,NULL,TBLTYPE_DYNAMIC,
                        id,(LPSPropTagArray)&cols,&data) && data);
    SPropValue props[2]={{0}};
    props[0].ulPropTag=id;
    props[0].Value.l=2;
    props[1].ulPropTag=cols.aulPropTag[1];
    props[1].Value.lpszA="second";
    SRow row={0,2,props};
    CHECK(!data->lpVtbl->HrModifyRow(data,&row));
    SSortOrderSet sort={1,0,0,{{id,TABLE_SORT_ASCEND}}};
    LPMAPITABLE view=NULL;
    CHECK(!data->lpVtbl->HrGetView(data,&sort,on_release,0x7777,&view) && view);
    props[0].Value.l=1;
    props[1].Value.lpszA="first";
    CHECK(!data->lpVtbl->HrModifyRow(data,&row));
    CHECK(!view->lpVtbl->GetRowCount(view,0,&n) && n==2);
    BOOKMARK bk=0;
    CHECK(!view->lpVtbl->CreateBookmark(view,&bk) && bk>2);
    LPSRowSet found=NULL;
    CHECK(!view->lpVtbl->QueryRows(view,1,TBL_NOADVANCE,&found) && found && found->cRows==1);
    CHECK(!strcmp(found->aRow[0].lpProps[1].Value.lpszA,"first"));
    pFreeProws(found);
    CHECK(!pHrQueryAllRows(view,NULL,NULL,NULL,3,&found) && found && found->cRows==2);
    CHECK(found->aRow[0].lpProps[0].Value.l==1);
    pFreeProws(found);
    CHECK(!view->lpVtbl->SeekRow(view,bk,0,NULL) && !view->lpVtbl->FreeBookmark(view,bk));
    CHECK(view->lpVtbl->SeekRow(view,bk,0,NULL)==MAPI_E_INVALID_BOOKMARK);
    CHECK(!data->lpVtbl->HrDeleteRow(data,props));
    CHECK(!view->lpVtbl->GetRowCount(view,0,&n) && n==1);
    CHECK(data->lpVtbl->Release(data)==1);
    CHECK(!view->lpVtbl->Release(view) && calls==1);
    puts("PASS data_mapi_table");
    return 0;
}
