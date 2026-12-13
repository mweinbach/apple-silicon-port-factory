// Container indices exist in the guest only. No path creation or migration.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>
typedef struct { DWORD version; LPSTR name, prefix, volume, title; } Container;
typedef BOOL (WINAPI *add_fn)(LPCWSTR,LPCWSTR,LPCWSTR,DWORD,DWORD,DWORD,void *,DWORD *);
typedef BOOL (WINAPI *del_fn)(LPCSTR,DWORD);
typedef HANDLE (WINAPI *first_fn)(DWORD *,Container *,DWORD *,DWORD);
typedef BOOL (WINAPI *next_fn)(HANDLE,Container *,DWORD *);
typedef BOOL (WINAPI *index_fn)(DWORD,DWORD *);
typedef BOOL (WINAPI *set_fn)(DWORD,DWORD);
typedef BOOL (WINAPI *notify_fn)(HWND,UINT,LONGLONG,DWORD,DWORD);
#define BIND(type,var,name) type var = (type)(void *)GetProcAddress(lib,#name); CHECK(var)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryA("wininet.dll");
    CHECK(lib && sizeof(Container) == 40);
    BIND(add_fn,add,CreateUrlCacheContainerW);
    BIND(del_fn,del,DeleteUrlCacheContainerA);
    BIND(first_fn,first,FindFirstUrlCacheContainerA);
    BIND(next_fn,next,FindNextUrlCacheContainerA);
    BIND(__typeof__(&FindCloseUrlCache),close_cursor,FindCloseUrlCache);
    BIND(index_fn,get,GetUrlCacheHeaderData);
    BIND(index_fn,inc,IncrementUrlCacheHeaderData);
    BIND(set_fn,set,SetUrlCacheHeaderData);
    BIND(notify_fn,notify,RegisterUrlCacheNotification);
    DWORD n = 0xdeadbeef, saved, modified = 0, count = 0;
    CHECK(!get(32,&n) && GetLastError()==ERROR_INVALID_PARAMETER && n==0xdeadbeef);
    CHECK(get(29,&saved) && set(29,88) && inc(29,&n) && n==89);
    CHECK(get(29,&n) && n==89 && set(29,saved));
    CHECK(!notify(NULL,0,0,0,1) && GetLastError()==ERROR_INVALID_PARAMETER);
    CHECK(!add(L"CacheGuest",L"CacheGuest:",NULL,16,1,1,NULL,NULL));
    CHECK(add(L"CacheGuest",L"CacheGuest:",NULL,16,1,0,NULL,NULL));
    CHECK(!add(L"CacheGuest",L"CacheGuest:",NULL,16,1,0,NULL,NULL) && GetLastError()==ERROR_ALREADY_EXISTS);
    CHECK(!first(&modified,NULL,&count,0) && GetLastError()==ERROR_INSUFFICIENT_BUFFER && count>=40);
    unsigned char buf[256];
    Container *info = (Container *)(buf+1);
    count = sizeof(buf)-1;
    HANDLE h = first(&modified,info,&count,0);
    CHECK(h && get(1,&n) && modified==n);
    int found = 0;
    do {
        if (!lstrcmpA(info->name,"CacheGuest")) {
            CHECK(!lstrcmpA(info->prefix,"CacheGuest:"));
            found++;
        }
        count = sizeof(buf)-1;
    } while (next(h,info,&count));
    CHECK(GetLastError()==ERROR_NO_MORE_ITEMS && found==1);
    CHECK(close_cursor(h));
    CHECK(!next(h,info,&count) && GetLastError()==ERROR_INVALID_HANDLE);
    CHECK(del("cacheguest",0));
    CHECK(!del("cacheguest",0) && GetLastError()==ERROR_FILE_NOT_FOUND);
    puts("PASS internet_cache_containers");
    return 0;
}
