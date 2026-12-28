#undef _WIN32_WINNT
#include "check.h"
_Static_assert(sizeof(DCB)==28 && sizeof(COMMCONFIG)==52 && sizeof(COMMPROP)==64, "serial ABI");
_Static_assert(sizeof(TAPE_GET_MEDIA_PARAMETERS)==32 && sizeof(TAPE_GET_DRIVE_PARAMETERS)==32, "tape ABI");

typedef BOOL (WINAPI *get_fn)(LPCSTR,LPCOMMCONFIG,LPDWORD);
typedef BOOL (WINAPI *set_fn)(LPCWSTR,LPCOMMCONFIG,DWORD);
typedef BOOL (WINAPI *state_fn)(HANDLE,LPDCB);
typedef BOOL (WINAPI *error_fn)(HANDLE,LPDWORD,LPCOMSTAT);
typedef DWORD (WINAPI *tape_fn)(HANDLE,DWORD,LPDWORD,LPVOID);
typedef BOOL (WINAPI *redirect_fn)(PVOID *);
typedef HRESULT (WINAPI *counter_fn)(ULONGLONG,ULONGLONG *,ULONGLONG *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE k=LoadLibraryA("kernel32.dll"), base=LoadLibraryA("kernelbase.dll");
    CHECK(k && base);
    get_fn get=(get_fn)(void *)GetProcAddress(k,"GetDefaultCommConfigA");
    set_fn set=(set_fn)(void *)GetProcAddress(k,"SetDefaultCommConfigW");
    state_fn state=(state_fn)(void *)GetProcAddress(base,"GetCommState");
    error_fn clear=(error_fn)(void *)GetProcAddress(k,"ClearCommError");
    tape_fn tape=(tape_fn)(void *)GetProcAddress(k,"GetTapeParameters");
    redirect_fn disable=(redirect_fn)(void *)GetProcAddress(base,"Wow64DisableWow64FsRedirection");
    counter_fn counter=(counter_fn)(void *)GetProcAddress(base,"ConvertAuxiliaryCounterToPerformanceCounter");
    CHECK(get && set && state && clear && tape && disable && counter);
    COMMCONFIG c, saved;
    DWORD n=1,errors=0x1234;
    memset(&c,0xcc,sizeof(c));
    CHECK(!get("COM1",&c,&n) && GetLastError()==ERROR_INSUFFICIENT_BUFFER);
    CHECK(n==sizeof(c) && c.dwSize==0xcccccccc);
    CHECK(!get("COM0",&c,&n) && GetLastError()==ERROR_BADKEY);
    CHECK(get("com8",&saved,&n) && saved.dcb.DCBlength==sizeof(DCB));
    c=saved;
    c.dcb.BaudRate=38400;
    CHECK(set(L"COM8",&c,sizeof(c)));
    memset(&c,0,sizeof(c));
    CHECK(get("COM8",&c,&n) && c.dcb.BaudRate==38400);
    CHECK(set(L"COM8",&saved,sizeof(saved)));
    CHECK(!state(NULL,&c.dcb) && GetLastError()==ERROR_INVALID_HANDLE && c.dcb.BaudRate==38400);
    CHECK(!clear(NULL,&errors,NULL) && errors==0x1234);
    n=1;
    CHECK(tape(NULL,GET_TAPE_DRIVE_INFORMATION,&n,&c)==ERROR_MORE_DATA && n==32);
    CHECK(tape(NULL,GET_TAPE_MEDIA_INFORMATION,&n,&c)==ERROR_INVALID_HANDLE);
    PVOID old=(PVOID)0x1234567890ULL;
    CHECK(!disable(&old) && old==(PVOID)0x1234567890ULL);
    ULONGLONG value=17,err=33;
    CHECK(counter(12,&value,&err)==E_NOTIMPL && value==17 && err==33);
    puts("PASS kernel_port_config");
    return 0;
}
