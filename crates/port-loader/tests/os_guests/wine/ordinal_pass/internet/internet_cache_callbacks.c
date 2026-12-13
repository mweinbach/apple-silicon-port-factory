// Private WinINet cache operations, DAV validation and local profile state.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>

typedef BOOL (WINAPI *operator_fn)(INTERNET_CACHE_ENTRY_INFOA *,DWORD *,void *);
typedef BOOL (WINAPI *visit_fn)(LPCSTR,DWORD,DWORD,GROUPID,void *,DWORD *,void *,operator_fn,void *);
typedef BOOL (WINAPI *dav_a_fn)(LPCSTR,LPCSTR,BOOL *,HWND,void *);
typedef BOOL (WINAPI *dav_w_fn)(LPCWSTR,LPCWSTR,BOOL *,HWND,void *);
typedef BOOL (WINAPI *enabled_fn)(void);
typedef BOOL (WINAPI *profile_fn)(DWORD *);
typedef BOOL (WINAPI *membership_fn)(LPCSTR,DWORD,GROUPID,LPBYTE,DWORD,void *);
typedef struct {
    unsigned calls;
    BOOL cancel;
    __typeof__(&DeleteUrlCacheEntryA) remove;
} State;
static const char first[]="https://cache.invalid/private-visit-1";
static const char second[]="https://cache.invalid/private-visit-2";
static BOOL WINAPI each(INTERNET_CACHE_ENTRY_INFOA *info, DWORD *size, void *opaque) {
    State *s = (State *)opaque;
    if (!s || !info || !size || info->dwStructSize != sizeof(*info) ||
        *size <= sizeof(*info) || *size > 1024 ||
        !info->lpszSourceUrlName || info->CacheEntryType != NORMAL_CACHE_ENTRY ||
        lstrcmpA(info->lpszSourceUrlName,s->calls ? second : first)) return FALSE;
    s->calls++;
    *size = 0xffffffff;
    if (s->cancel) return FALSE;
    return s->remove(info->lpszSourceUrlName);
}

#define SLOT(type,var,index,symbol) type var=(type)(void *)GetProcAddress(lib,MAKEINTRESOURCEA(index)); \
    CHECK(var && !GetProcAddress(lib,#symbol) && !GetProcAddress(lib,"#" #index))
#define BIND(type,var,symbol) type var=(type)(void *)GetProcAddress(lib,#symbol); CHECK(var)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryA("wininet.dll");
    CHECK(lib);
    SLOT(visit_fn,visit,103,PerformOperationOverUrlCacheA);
    SLOT(dav_a_fn,detect,104,HttpCheckDavComplianceA);
    SLOT(dav_w_fn,detectw,105,HttpCheckDavComplianceW);
    SLOT(enabled_fn,profiles,112,IsProfilesEnabled);
    BIND(__typeof__(&CreateUrlCacheGroup),create,CreateUrlCacheGroup);
    BIND(__typeof__(&DeleteUrlCacheGroup),erase,DeleteUrlCacheGroup);
    BIND(__typeof__(&CommitUrlCacheEntryA),commit,CommitUrlCacheEntryA);
    BIND(__typeof__(&DeleteUrlCacheEntryA),discard,DeleteUrlCacheEntryA);
    BIND(membership_fn,assign,SetUrlCacheEntryGroupA);
    HMODULE user = LoadLibraryA("userenv.dll");
    CHECK(user);
    profile_fn profile = (profile_fn)(void *)GetProcAddress(user,"GetProfileType");
    CHECK(profile);
    DWORD kind = 0x1111;
    BOOL expected = profile(&kind);
    SetLastError(0x1451);
    CHECK(profiles()==expected && GetLastError()==0x1451);
    BOOL found = 0x154;
    CHECK(!detect("http://outside.invalid/","1,2",&found,NULL,NULL));
    CHECK(GetLastError()==ERROR_INVALID_PARAMETER && found==0x154);
    CHECK(!detectw(L"http://outside.invalid/",L"2",&found,NULL,NULL));
    CHECK(GetLastError()==ERROR_NOT_SUPPORTED && found==0x154);
    FILETIME zero = {0,0};
    State state = {0,TRUE,discard};
    GROUPID group = create(0,NULL);
    CHECK(group);
    CHECK(commit(first,NULL,zero,zero,NORMAL_CACHE_ENTRY,NULL,0,NULL,NULL));
    CHECK(commit(second,NULL,zero,zero,NORMAL_CACHE_ENTRY,NULL,0,NULL,NULL));
    CHECK(assign(first,0,group,NULL,0,NULL));
    CHECK(assign(second,0,group,NULL,0,NULL));
    CHECK(!visit(NULL,1,0,group,NULL,NULL,NULL,each,&state));
    CHECK(GetLastError()==ERROR_INVALID_PARAMETER && state.calls==0);
    CHECK(!visit(NULL,0,0,group,NULL,NULL,NULL,each,&state) && state.calls==1);
    state.calls=0;
    state.cancel=FALSE;
    CHECK(visit(NULL,0,NORMAL_CACHE_ENTRY,group,NULL,NULL,NULL,each,&state) && state.calls==2);
    CHECK(!visit(NULL,0,0,group,NULL,NULL,NULL,each,&state));
    CHECK(GetLastError()==ERROR_NO_MORE_FILES && state.calls==2);
    CHECK(erase(group,0,NULL));
    puts("PASS internet_cache_callbacks");
    return 0;
}
