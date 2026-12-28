// GDI recording, virtual printer job lifetime and callback reentry.
#undef _WIN32_WINNT
#include "check.h"
#define PROC(name) __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(gdi,#name); CHECK(p##name)

static __typeof__(&CancelDC) cancel_dc;
static int cancel_called;
static BOOL CALLBACK stop_pending(HDC dc,int status) {
    if (!status && cancel_dc(dc)) ++cancel_called;
    return TRUE;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE gdi=LoadLibraryW(L"gdi32.dll");
    CHECK(gdi);
    PROC(CreateEnhMetaFileW); PROC(CloseEnhMetaFile); PROC(GetEnhMetaFileHeader);
    PROC(GetEnhMetaFileDescriptionW); PROC(DeleteEnhMetaFile); PROC(GdiComment);
    PROC(GetObjectType); PROC(Rectangle);
    PROC(CreateMetaFileA); PROC(CloseMetaFile); PROC(GetMetaFileBitsEx); PROC(DeleteMetaFile);
    PROC(CreateDCW); PROC(CreateICW); PROC(DeleteDC); PROC(SetAbortProc); PROC(CancelDC);
    PROC(StartDocW); PROC(StartPage); PROC(EndPage); PROC(AbortDoc); PROC(Escape);
    BOOL (WINAPI *isprint)(HDC)=(void *)GetProcAddress(gdi,"GdiIsMetaPrintDC");
    CHECK(isprint);

    const WCHAR title[]=L"App\0Title\0";
    const RECT frame={0,0,200,300};
    HDC rec=pCreateEnhMetaFileW(NULL,NULL,&frame,title);
    CHECK(rec && pGetObjectType(rec)==OBJ_ENHMETADC);
    CHECK(!pCloseMetaFile(rec));
    CHECK(pGdiComment(rec,3,(const BYTE *)"abc"));
    CHECK(pRectangle(rec,1,2,9,10));
    HENHMETAFILE emf=pCloseEnhMetaFile(rec);
    CHECK(emf && !pCloseEnhMetaFile(rec));
    WCHAR text[20]={0};
    CHECK(pGetEnhMetaFileDescriptionW(emf,20,text)==sizeof(title)/sizeof(WCHAR));
    CHECK(!memcmp(text,title,sizeof(title)));
    ENHMETAHEADER head;
    CHECK(pGetEnhMetaFileHeader(emf,sizeof(head),&head)==sizeof(head));
    CHECK(head.nRecords==4 && head.nHandles==1 && head.rclBounds.left==1 && head.rclBounds.bottom==9);
    CHECK(!memcmp(&frame,&head.rclFrame,sizeof(frame)));
    CHECK(pDeleteEnhMetaFile(emf));

    rec=pCreateMetaFileA(NULL);
    CHECK(rec && pGetObjectType(rec)==OBJ_METADC);
    CHECK(!pGdiComment(rec,3,(const BYTE *)"abc"));
    CHECK(pRectangle(rec,3,4,5,6));
    HMETAFILE wmf=pCloseMetaFile(rec);
    CHECK(wmf && pGetMetaFileBitsEx(wmf,0,NULL)>24);
    CHECK(pDeleteMetaFile(wmf));

    const WCHAR queue[]=L"Microsoft Print to PDF";
    HDC info=pCreateICW(L"WINSPOOL",queue,NULL,NULL);
    CHECK(info && pStartDocW(info,NULL)<0 && pDeleteDC(info));
    HDC dc=pCreateDCW(L"WINSPOOL",queue,NULL,NULL);
    CHECK(dc && !isprint(dc));
    cancel_dc=pCancelDC;
    CHECK(pSetAbortProc(dc,stop_pending)>0);
    CHECK(pStartDocW(dc,NULL)<0 && cancel_called==1 && !isprint(dc));
    CHECK(pSetAbortProc(dc,NULL)>0);
    DOCINFOW doc={sizeof(doc),L"Virtual page",NULL,NULL,0};
    int id=pStartDocW(dc,&doc);
    CHECK(id>0 && isprint(dc) && pGetObjectType(dc)==OBJ_DC);
    CHECK(pStartDocW(dc,NULL)<0 && pStartPage(dc)>0 && pStartPage(dc)<0);
    POINT size={0,0};
    CHECK(pEscape(dc,GETPHYSPAGESIZE,0,NULL,&size)>0 && size.x>0 && size.y>0);
    CHECK(pRectangle(dc,10,10,60,60) && pEndPage(dc)>0 && pEndPage(dc)<0);
    CHECK(pAbortDoc(dc)>0 && !isprint(dc));
    CHECK(pDeleteDC(dc));
    puts("PASS gdiplus_record_print");
    return 0;
}
