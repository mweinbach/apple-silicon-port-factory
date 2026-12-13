// Enhanced-metafile table ownership, callback reentry, validation and mapping.
#undef _WIN32_WINNT
#include "check.h"
#define PROC(name) __typeof__(&name) p##name=(void*)GetProcAddress(gdi,#name); CHECK(p##name)
static __typeof__(&PlayEnhMetaFileRecord) play;
static __typeof__(&DeleteEnhMetaFile) drop;
static __typeof__(&CancelDC) cancel;
static HENHMETAFILE source;
static int seen,ok;
static int CALLBACK visit(HDC dc,HANDLETABLE *ht,const ENHMETARECORD *rec,int n,LPARAM data) {
    ++seen;
    if (!ht || ht->objectHandle[0]!=source || n!=2 || !rec) return 0;
    if (data==1) {
        if (!dc && seen==1 && rec->iType==EMR_HEADER && !drop(source)) return 0;
        if (rec->iType==EMR_EOF) ok=seen==5;
        return 1;
    }
    if (data==2) {
        ok=cancel(dc);
        return 1;
    }
    if (!dc || data!=3) return 0;
    if (rec->iType==EMR_RECTANGLE) {
        DWORD *size=(DWORD *)&rec->nSize;
        DWORD was=*size;
        *size=was+4;
        if (play(dc,ht,rec,n)) return 0;
        *size=was;
    }
    if (!play(dc,ht,rec,n)) return 0;
    if (rec->iType==EMR_EOF) ok=seen==5 && ht->objectHandle[1]!=NULL;
    return 1;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE gdi=LoadLibraryW(L"gdi32.dll");
    CHECK(gdi);
    PROC(SetEnhMetaFileBits); PROC(DeleteEnhMetaFile); PROC(EnumEnhMetaFile);
    PROC(PlayEnhMetaFile); PROC(PlayEnhMetaFileRecord); PROC(CancelDC);
    PROC(GetCurrentObject); PROC(CreateCompatibleDC); PROC(CreateCompatibleBitmap);
    PROC(SelectObject); PROC(GetPixel); PROC(DeleteObject); PROC(DeleteDC);
    PROC(Pie); PROC(CreateSolidBrush); PROC(GetStockObject);
    play=pPlayEnhMetaFileRecord;
    drop=pDeleteEnhMetaFile;
    cancel=pCancelDC;
    DWORD bits[] = {1,108,0,0,10,10,0,0,100,100,ENHMETA_SIGNATURE,0x10000,188,5,2,
                    0,0,0,1000,1000,100,100,0,0,0,100000,100000,
                    EMR_CREATEBRUSHINDIRECT,24,1,BS_SOLID,0x935722,0,
                    EMR_SELECTOBJECT,12,1,
                    EMR_RECTANGLE,24,1,1,9,9,EMR_EOF,20,0,16,20};
    CHECK(sizeof(bits)==188);
    source=pSetEnhMetaFileBits(sizeof(bits),(const BYTE *)bits);
    HDC dc=pCreateCompatibleDC(NULL);
    HBITMAP bitmap=pCreateCompatibleBitmap(dc,48,32);
    HGDIOBJ old=pSelectObject(dc,bitmap);
    HGDIOBJ before=pGetCurrentObject(dc,OBJ_BRUSH);
    CHECK(source && old && before);
    RECT rect={4,6,24,26};
    CHECK(!pPlayEnhMetaFile(dc,source,NULL));
    CHECK(!pEnumEnhMetaFile(dc,source,visit,(void*)2,&rect));
    CHECK(ok && seen==1);
    ok=seen=0;
    CHECK(pEnumEnhMetaFile(dc,source,visit,(void*)3,&rect));
    CHECK(ok && seen==5 && pGetCurrentObject(dc,OBJ_BRUSH)==before);
    CHECK(pGetPixel(dc,10,12)==0x935722);
    CHECK(pGetPixel(dc,5,10)==0);
    rect.left=24;
    rect.right=44;
    CHECK(pPlayEnhMetaFile(dc,source,&rect));
    CHECK(pGetPixel(dc,30,12)==0x935722);
    ok=seen=0;
    CHECK(pEnumEnhMetaFile(NULL,source,visit,(void*)1,NULL));
    CHECK(ok && seen==5 && !pDeleteEnhMetaFile(source));
    HBRUSH fill=pCreateSolidBrush(0x772211);
    HGDIOBJ pen=pSelectObject(dc,pGetStockObject(NULL_PEN));
    CHECK(pen && pSelectObject(dc,fill)==before);
    CHECK(pPie(dc,2,2,22,22,22,12,12,2));
    CHECK(pGetPixel(dc,14,9)==0x772211 && pGetPixel(dc,9,9)!=0x772211);
    CHECK(pSelectObject(dc,before)==fill && pDeleteObject(fill));
    CHECK(pSelectObject(dc,pen));
    CHECK(pSelectObject(dc,old)==bitmap && pDeleteObject(bitmap));
    CHECK(pDeleteDC(dc));
    puts("PASS gdiplus_emf_play");
    return 0;
}
