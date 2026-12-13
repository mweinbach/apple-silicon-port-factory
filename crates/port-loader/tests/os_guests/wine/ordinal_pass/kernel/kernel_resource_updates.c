// Scratch-only PE metadata fixture, with no code or entry point.
#undef _WIN32_WINNT
#include "check.h"
typedef HANDLE (WINAPI *begin_fn)(LPCWSTR,BOOL);
typedef BOOL (WINAPI *put_fn)(HANDLE,LPCSTR,LPCSTR,WORD,void *,DWORD);
typedef BOOL (WINAPI *end_fn)(HANDLE,BOOL);
typedef DWORD (WINAPI *size_fn)(LPCWSTR,DWORD *);
typedef DWORD (WINAPI *install_fn)(DWORD,LPCWSTR,LPCWSTR,LPCWSTR,LPCWSTR,LPCWSTR,LPWSTR,UINT *);
static void put16(BYTE *p,WORD w){memcpy(p,&w,2);}
static void put32(BYTE *p,DWORD d){memcpy(p,&d,4);}
static LPCWSTR leaf(LPCWSTR name) {
    LPCWSTR leaf=name;
    for(;*name;name++) if(*name==L'\\') leaf=name+1;
    return leaf;
}
int main(void){
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE k=LoadLibraryA("kernel32.dll"),v=LoadLibraryA("version.dll");
    CHECK(k && v);
    begin_fn begin=(begin_fn)(void *)GetProcAddress(k,"BeginUpdateResourceW");
    put_fn put=(put_fn)(void *)GetProcAddress(k,"UpdateResourceA");
    end_fn end=(end_fn)(void *)GetProcAddress(k,"EndUpdateResourceA");
    size_fn size=(size_fn)(void *)GetProcAddress(v,"GetFileVersionInfoSizeW");
    install_fn install=(install_fn)(void *)GetProcAddress(v,"VerInstallFileW");
    CHECK(begin && put && end && size && install);
    BYTE image[1024]={0},info[92]={0};
    image[0]='M';image[1]='Z';image[64]='P';image[65]='E';
    put32(image+60,64);put16(image+68,0x8664);put16(image+70,1);
    put16(image+84,240);put16(image+86,0x2002);put16(image+88,0x20b);
    put32(image+96,512);put32(image+120,4096);put32(image+124,512);
    put32(image+144,8192);put32(image+148,512);put32(image+196,16);
    memcpy(image+328,".data",5);put32(image+336,512);put32(image+340,4096);
    put32(image+344,512);put32(image+348,512);put32(image+364,0x40000040);
    put16(info,92);put16(info+2,52);memcpy(info+6,L"VS_VERSION_INFO",32);
    put32(info+40,0xfeef04bd);put32(info+48,0x10000);
    WCHAR dir[MAX_PATH],name[MAX_PATH],other[MAX_PATH],temp[MAX_PATH]={0};
    CHECK(GetTempPathW(MAX_PATH,dir) && GetTempFileNameW(dir,L"rsq",0,name));
    CHECK(GetTempFileNameW(dir,L"rso",0,other));
    HANDLE f=CreateFileW(name,GENERIC_WRITE,0,NULL,OPEN_EXISTING,0,NULL);
    DWORD written=0;
    CHECK(f!=INVALID_HANDLE_VALUE && WriteFile(f,image,sizeof(image),&written,NULL));
    CHECK(written==sizeof(image) && CloseHandle(f));
    HANDLE h=begin(name,FALSE);
    CHECK(h && put(h,MAKEINTRESOURCEA(16),"#1",0,info,sizeof(info)));
    CHECK(end(h,TRUE) && !size(name,NULL));
    h=begin(name,TRUE);
    CHECK(h && put(h,MAKEINTRESOURCEA(16),"#1",0,info,sizeof(info)));
    memset(info,0xcc,sizeof(info));
    CHECK(end(h,FALSE) && size(name,NULL)>=92);
    UINT n=MAX_PATH;
    CHECK(install(0,leaf(name),leaf(other),dir,dir,NULL,temp,&n)==0);
    CHECK(size(other,NULL)==size(name,NULL));
    CHECK(DeleteFileW(name) && DeleteFileW(other));
    puts("PASS kernel_resource_updates");
    return 0;
}
