#undef _WIN32_WINNT
#include "check.h"
typedef const BYTE *(WINAPI *validate_fn)(DWORD *,ULONG);
typedef BOOL (WINAPI *date_fn)(void *,const BYTE *,DWORD,BOOL,BOOL,BOOL,LPARAM);
typedef BOOL (WINAPI *time_fn)(void *,const BYTE *,DWORD,BOOL,BOOL,LPARAM);
typedef BOOL (WINAPI *cal_fn)(void *,const BYTE *,DWORD,DWORD,BOOL,BOOL,BOOL,LPARAM);
typedef void **(WINAPI *bounds_fn)(void);
static int seen;
static BOOL CALLBACK date_cb(WCHAR *text,DWORD id,LPARAM param){
    if(text && *text && id==1 && param==42) seen|=1;
    return FALSE;
}
static BOOL CALLBACK time_cb(WCHAR *text,LPARAM param){
    if(text && *text && param==43) seen|=2;
    return FALSE;
}
static BOOL CALLBACK cal_cb(WCHAR *text,DWORD id,WCHAR *reserved,LPARAM param){
    if(text && *text && id==1 && !reserved && param==44) seen|=4;
    return FALSE;
}
int main(void){
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE kb=LoadLibraryA("kernelbase.dll");
    CHECK(kb);
    validate_fn validate=(validate_fn)(void *)GetProcAddress(kb,"NlsValidateLocale");
    date_fn date=(date_fn)(void *)GetProcAddress(kb,"Internal_EnumDateFormats");
    time_fn timefmt=(time_fn)(void *)GetProcAddress(kb,"Internal_EnumTimeFormats");
    cal_fn calendar=(cal_fn)(void *)GetProcAddress(kb,"Internal_EnumCalendarInfo");
    bounds_fn bounds=(bounds_fn)(void *)GetProcAddress(kb,"KernelBaseGetGlobalData");
    CHECK(validate && date && timefmt && calendar && bounds);
    DWORD id=0x400,bad=0xffffffff;
    const BYTE *locale=validate(&id,0);
    CHECK(locale && id!=0x400 && *(const WORD *)(locale+8)==(WORD)id);
    CHECK(!validate(&bad,0));
    CHECK(date((void *)date_cb,locale,1,TRUE,TRUE,TRUE,42));
    CHECK(timefmt((void *)time_cb,locale,0,TRUE,TRUE,43));
    CHECK(calendar((void *)cal_cb,locale,1,1,TRUE,TRUE,TRUE,44));
    CHECK(seen==7);
    void **table=bounds();
    CHECK(table && (UINT_PTR)table[1]-(UINT_PTR)table[0]==65536*16);
    puts("PASS kernel_nls_tokens");
    return 0;
}
