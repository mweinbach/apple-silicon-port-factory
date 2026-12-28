// HENHMETAFILE ownership across GDI32 and GDI+, including all priority slots.
#undef _WIN32_WINNT
#include "check.h"
#define PROC(dll, name) __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(dll,#name); CHECK(p##name)
#define GP(ret,name,args) ret (WINAPI *name) args = (void *)GetProcAddress(gp,#name); CHECK(name)
#define SLOT(dll,n,name) CHECK((void *)name == (void *)GetProcAddress(dll,MAKEINTRESOURCEA(n)))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE gp = LoadLibraryW(L"gdiplus.dll"), gdi = LoadLibraryW(L"gdi32.dll");
    HMODULE img = LoadLibraryW(L"msimg32.dll");
    CHECK(gp && gdi && img);
    void (WINAPI *vSetDdrawflag)(void) = (void *)GetProcAddress(img,"vSetDdrawflag");
    CHECK(vSetDdrawflag);
    SLOT(img,1,vSetDdrawflag);
    SetLastError(777);
    vSetDdrawflag();
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);
    PROC(gdi,SetEnhMetaFileBits);
    PROC(gdi,GetEnhMetaFileBits);
    PROC(gdi,GetEnhMetaFileHeader);
    PROC(gdi,DeleteEnhMetaFile);
    PROC(gdi,CopyEnhMetaFileW);
    PROC(gdi,SetWinMetaFileBits);
    GP(UINT,GdiplusStartup,(ULONG_PTR *, const void *, void *));
    GP(void,GdiplusShutdown,(ULONG_PTR));
    GP(UINT,GdipGetMetafileHeaderFromEmf,(HENHMETAFILE,void *));
    GP(UINT,GdipCreateMetafileFromEmf,(HENHMETAFILE,BOOL,void **));
    GP(UINT,GdipGetHemfFromMetafile,(void *,HENHMETAFILE *));
    GP(UINT,GdipEmfToWmfBits,(HENHMETAFILE,UINT,BYTE *,INT,INT));
    GP(UINT,GdipDisposeImage,(void *));
    GP(UINT,GdipGetPathGradientPath,(void *,void *));
    GP(UINT,GdipSetPathGradientPath,(void *,const void *));
    GP(UINT,GdipSetImageAttributesCachedBackground,(void *,BOOL));
    SLOT(gp,102,GdipCreateMetafileFromEmf);
    SLOT(gp,191,GdipEmfToWmfBits);
    SLOT(gp,266,GdipGetHemfFromMetafile);
    SLOT(gp,302,GdipGetMetafileHeaderFromEmf);
    SLOT(gp,319,GdipGetPathGradientPath);
    SLOT(gp,503,GdipSetImageAttributesCachedBackground);
    SLOT(gp,537,GdipSetPathGradientPath);
    ULONG_PTR token = 0, input[] = {1,0,0};
    CHECK(!GdiplusStartup(&token,input,NULL));
    CHECK(GdipGetPathGradientPath(NULL,NULL)==6);
    CHECK(GdipSetPathGradientPath(NULL,NULL)==6);
    CHECK(GdipSetImageAttributesCachedBackground(NULL,TRUE)==6);
    DWORD bits[] = {1,108,0,0,31,31,0,0,2540,2540,ENHMETA_SIGNATURE,0x10000,152,3,1,
                    0,0,0,960,960,254,254,0,0,0,254000,254000,
                    EMR_RECTANGLE,24,0,0,32,32,EMR_EOF,20,0,16,20};
    CHECK(sizeof(bits)==152);
    HENHMETAFILE h=pSetEnhMetaFileBits(sizeof(bits),(BYTE *)bits);
    CHECK(h && pGetEnhMetaFileHeader(h,0,NULL)==108);
    HENHMETAFILE other=pCopyEnhMetaFileW(h,NULL);
    CHECK(other && other != h && pDeleteEnhMetaFile(other));
    BYTE header[142];
    memset(header,0x55,sizeof(header));
    CHECK(GdipGetMetafileHeaderFromEmf(NULL,header+1)==2 && header[1]==0x55);
    CHECK(!GdipGetMetafileHeaderFromEmf(h,header+1));
    DWORD info[10];
    memcpy(info,header+1,sizeof(info));
    CHECK(info[0]==3 && info[1]==152 && info[8]==96 && info[9]==96);
    CHECK(header[0]==0x55 && header[141]==0x55);
    void *m=(void *)1;
    CHECK(GdipCreateMetafileFromEmf(NULL,TRUE,&m)==2 && m==(void *)1);
    CHECK(!GdipCreateMetafileFromEmf(h,FALSE,&m));
    CHECK(!GdipDisposeImage(m) && pGetEnhMetaFileBits(h,0,NULL)==152);
    CHECK(!GdipCreateMetafileFromEmf(h,TRUE,&m));
    HENHMETAFILE out=NULL;
    CHECK(!GdipGetHemfFromMetafile(m,&out) && out==h);
    out=(HENHMETAFILE)1;
    CHECK(GdipGetHemfFromMetafile(m,&out)==2 && out==(HENHMETAFILE)1);
    CHECK(!GdipDisposeImage(m));
    BYTE wmf[1024];
    memset(wmf,0x55,sizeof(wmf));
    UINT n=GdipEmfToWmfBits(h,0,NULL,MM_ANISOTROPIC,1);
    CHECK(n>sizeof(bits) && n<sizeof(wmf));
    CHECK(!GdipEmfToWmfBits(h,n-1,wmf,MM_ANISOTROPIC,1) && wmf[0]==0x55);
    CHECK(GdipEmfToWmfBits(h,n,wmf,MM_ANISOTROPIC,1)==n && wmf[n]==0x55);
    CHECK(!memcmp(wmf+28,"WMFC",4));
    HENHMETAFILE restored=pSetWinMetaFileBits(n,wmf,NULL,NULL);
    CHECK(restored && restored!=h);
    BYTE copy[152];
    CHECK(pGetEnhMetaFileBits(restored,sizeof(copy),copy)==sizeof(copy));
    CHECK(!memcmp(bits,copy,sizeof(copy)));
    CHECK(pDeleteEnhMetaFile(restored));
    CHECK(!GdipCreateMetafileFromEmf(h,TRUE,&m));
    CHECK(!GdipDisposeImage(m));
    CHECK(!pDeleteEnhMetaFile(h));
    GdiplusShutdown(token);
    puts("PASS gdiplus_emf");
    return 0;
}
