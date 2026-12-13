// Independent local to server and server to local clipboard metafiles.
#undef _WIN32_WINNT
#include "check.h"
#define PROC(lib,name) __typeof__(&name) p##name=(__typeof__(&name))(void *)GetProcAddress(lib,#name); CHECK(p##name)
typedef HANDLE (WINAPI *MakeServer)(HANDLE);
typedef HENHMETAFILE (WINAPI *MakeEnhanced)(HANDLE);
typedef HGLOBAL (WINAPI *MakePicture)(HANDLE);
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE gdi=LoadLibraryW(L"gdi32.dll"), kernel=LoadLibraryW(L"kernel32.dll");
    CHECK(gdi && kernel);
    PROC(gdi,CreateEnhMetaFileW);
    PROC(gdi,CloseEnhMetaFile);
    PROC(gdi,Rectangle);
    PROC(gdi,DeleteEnhMetaFile);
    PROC(gdi,DeleteMetaFile);
    PROC(gdi,GetEnhMetaFileBits);
    PROC(gdi,GetMetaFileBitsEx);
    PROC(gdi,DeleteObject);
    PROC(kernel,GlobalLock);
    PROC(kernel,GlobalUnlock);
    PROC(kernel,GlobalFree);
    MakeServer toServer=(void *)GetProcAddress(gdi,"GdiConvertEnhMetaFile");
    MakeServer toServerPic=(void *)GetProcAddress(gdi,"GdiConvertMetaFilePict");
    MakeEnhanced toEMF=(void *)GetProcAddress(gdi,"GdiCreateLocalEnhMetaFile");
    MakePicture toPic=(void *)GetProcAddress(gdi,"GdiCreateLocalMetaFilePict");
    CHECK(toServer && toServerPic && toEMF && toPic);
    RECT frame={0,0,2540,1270};
    HDC dc=pCreateEnhMetaFileW(NULL,NULL,&frame,NULL);
    CHECK(dc && pRectangle(dc,1,1,25,25));
    HENHMETAFILE original=pCloseEnhMetaFile(dc);
    CHECK(original);
    BYTE expected[512], data[512];
    UINT n=pGetEnhMetaFileBits(original,sizeof(expected),expected);
    CHECK(n>=128 && n<=sizeof(expected));
    HANDLE server=toServer(original);
    CHECK(server && pDeleteEnhMetaFile(original));
    HENHMETAFILE local=toEMF(server);
    HGLOBAL picture=toPic(server);
    CHECK(local && picture && pDeleteObject(server));
    CHECK(!toEMF(server) && !toPic(server));
    CHECK(pGetEnhMetaFileBits(local,sizeof(data),data)==n && !memcmp(data,expected,n));
    CHECK(pDeleteEnhMetaFile(local));
    METAFILEPICT *p=pGlobalLock(picture);
    CHECK(p && p->mm==MM_ANISOTROPIC && p->xExt==2540 && p->yExt==1270);
    HMETAFILE standard=p->hMF;
    pGlobalUnlock(picture);
    CHECK(pGetMetaFileBitsEx(standard,0,NULL)>24);
    HANDLE other=toServerPic(picture);
    CHECK(other && !pGlobalFree(picture) && pDeleteMetaFile(standard));
    local=toEMF(other);
    picture=toPic(other);
    CHECK(local && picture && pDeleteObject(other));
    CHECK(pGetEnhMetaFileBits(local,sizeof(data),data)==n && !memcmp(data,expected,n));
    CHECK(pDeleteEnhMetaFile(local));
    p=pGlobalLock(picture);
    CHECK(p && p->hMF && p->xExt==2540 && p->yExt==1270);
    standard=p->hMF;
    pGlobalUnlock(picture);
    CHECK(!pGlobalFree(picture) && pDeleteMetaFile(standard));
    puts("PASS gdiplus_server_metafile");
    return 0;
}
