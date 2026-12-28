// Win32u's Wine-private client descriptor and USER32 lifetime.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(mod, ret, name, ...) ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); CHECK(name)
typedef struct { USHORT length, max; WCHAR *text; } Name;
typedef struct { UINT width, height; HBITMAP color, alpha, mask; POINT hot; } Frame;
typedef struct { UINT flags, steps, count, delay; Frame *frames; UINT *seq, *rates; HRSRC key; } Image;
_Static_assert(sizeof(Frame)==40 && sizeof(Image)==48, "Win64 descriptor");
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE n = LoadLibraryW(L"win32u.dll"), g = LoadLibraryW(L"gdi32.dll"), u = LoadLibraryW(L"user32.dll");
    CHECK(n && g && u);
    BIND(n,ULONG_PTR,NtUserCallOneParam,ULONG_PTR,UINT);
    BIND(n,BOOL,NtUserDestroyCursor,HANDLE,UINT);
    BIND(n,HANDLE,NtUserFindExistingCursorIcon,Name*,Name*,HRSRC);
    BIND(n,BOOL,NtUserSetCursorIconData,HANDLE,Name*,Name*,Image*);
    BIND(n,HANDLE,NtUserGetCursorFrameInfo,HANDLE,UINT,DWORD*,DWORD*);
    BIND(n,BOOL,NtUserGetIconSize,HANDLE,UINT,LONG*,LONG*);
    BIND(n,BOOL,NtUserGetIconInfo,HANDLE,ICONINFO*,Name*,Name*,DWORD*,LONG);
    BIND(g,HBITMAP,CreateBitmap,int,int,UINT,UINT,const void*);
    BIND(g,BOOL,DeleteObject,HGDIOBJ);
    BIND(g,DWORD,GetObjectType,HGDIOBJ);
    BIND(u,BOOL,DestroyCursor,HCURSOR);
    BIND(u,BOOL,GetIconInfo,HICON,ICONINFO*);
    HANDLE cursor = (HANDLE)NtUserCallOneParam(0,0);
    CHECK(cursor);
    BYTE planes[4] = {0,0,0x80,0};
    Frame frames[2] = {{1,1,0,0,0,{0,0}}, {2,1,0,0,0,{1,0}}};
    frames[0].mask = CreateBitmap(1,2,1,1,planes);
    frames[1].mask = CreateBitmap(2,2,1,1,planes);
    CHECK(frames[0].mask && frames[1].mask);
    UINT seq[] = {1,2,1}, rates[] = {11,14,16};
    Image image = {0,3,2,6,frames,seq,rates,0};
    CHECK(!NtUserSetCursorIconData(cursor,NULL,NULL,&image));
    CHECK(GetObjectType(frames[0].mask)==OBJ_BITMAP && GetObjectType(frames[1].mask)==OBJ_BITMAP);
    seq[1]=0;
    CHECK(NtUserSetCursorIconData(cursor,NULL,NULL,&image));
    CHECK(!NtUserSetCursorIconData(cursor,NULL,NULL,&image) && GetLastError()==ERROR_INVALID_CURSOR_HANDLE);
    ICONINFO info;
    CHECK(GetIconInfo(cursor,&info) && !info.fIcon && info.xHotspot==1 && info.hbmMask);
    CHECK(DeleteObject(info.hbmMask));
    DWORD rate=999, count=999;
    HANDLE first = NtUserGetCursorFrameInfo(cursor,0,&rate,&count);
    CHECK(first && first!=cursor && rate==11 && count==3);
    CHECK(NtUserGetCursorFrameInfo(cursor,2,&rate,&count)==first && rate==11);
    CHECK(!NtUserGetCursorFrameInfo(cursor,3,&rate,&count) && rate==11 && count==3);
    LONG w=0,h=0;
    CHECK(NtUserGetIconSize(cursor,1,&w,&h) && w==1 && h==2);
    CHECK(NtUserGetIconSize(cursor,2,&w,&h) && w==2 && h==2);
    CHECK(DestroyCursor(cursor) && !NtUserDestroyCursor(cursor,0));
    CHECK(!GetObjectType(frames[0].mask) && !GetObjectType(frames[1].mask));

    HANDLE icon = (HANDLE)NtUserCallOneParam(1,0);
    CHECK(icon);
    frames[0].mask = CreateBitmap(1,2,1,1,planes);
    Name module = {16,18,L"test.dll"}, id = {0,0,MAKEINTRESOURCEW(42)};
    Image shared = {LR_SHARED,0,0,0,frames,0,0,(HRSRC)(ULONG_PTR)234};
    CHECK(NtUserSetCursorIconData(icon,&module,&id,&shared));
    CHECK(NtUserDestroyCursor(icon,0));
    CHECK(NtUserFindExistingCursorIcon(&module,NULL,shared.key)==icon);
    CHECK(!NtUserFindExistingCursorIcon(&module,&id,NULL));
    WCHAR out[4] = {1,1,1,1};
    Name output = {0,6,out};
    id.text = NULL;
    CHECK(NtUserGetIconInfo(icon,&info,&output,&id,NULL,0) && info.fIcon && info.hbmMask);
    CHECK(output.length==3 && !memcmp(out,L"tes",6) && out[3]==1 && (ULONG_PTR)id.text==42);
    CHECK(DeleteObject(info.hbmMask));
    puts("PASS win32u_icons");
    return 0;
}
