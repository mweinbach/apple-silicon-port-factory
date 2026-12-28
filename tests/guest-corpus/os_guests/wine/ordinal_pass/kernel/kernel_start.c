// Only failing launch requests. The test never starts a child.
#undef _WIN32_WINNT
#include "check.h"
typedef BOOL (WINAPI *read_fn)(DWORD, LPCVOID, LPVOID, SIZE_T, SIZE_T *);
typedef BOOL (WINAPI *create_fn)(HANDLE, LPCWSTR, LPWSTR, LPSECURITY_ATTRIBUTES, LPSECURITY_ATTRIBUTES, BOOL, DWORD,
                                  LPVOID, LPCWSTR, LPSTARTUPINFOW, LPPROCESS_INFORMATION, PHANDLE);
typedef UINT (WINAPI *exec_fn)(LPCSTR, UINT);
typedef DWORD (WINAPI *load_fn)(LPCSTR, LPVOID);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE k=LoadLibraryA("kernel32.dll"), base=LoadLibraryA("kernelbase.dll"), nt=LoadLibraryA("ntdll.dll");
    CHECK(k && base && nt);
    read_fn read=(read_fn)(void *)GetProcAddress(k,"Toolhelp32ReadProcessMemory");
    create_fn create=(create_fn)(void *)GetProcAddress(base,"CreateProcessInternalW");
    exec_fn exec=(exec_fn)(void *)GetProcAddress(k,"WinExec");
    load_fn load=(load_fn)(void *)GetProcAddress(k,"LoadModule");
    CHECK(read && create && exec && load);
    CHECK(GetProcAddress(k,"RaiseFailFastException") && GetProcAddress(base,"RaiseFailFastException"));
    CHECK(GetProcAddress(k,"RtlIsEcCode") && GetProcAddress(nt,"RtlIsEcCode"));
    CHECK(GetProcAddress(k,"ResolveDelayLoadedAPI") && GetProcAddress(base,"ResolveDelayLoadedAPI"));
    CHECK(GetProcAddress(k,"__chkstk") && GetProcAddress(base,"__chkstk") && GetProcAddress(nt,"__chkstk"));
    CHECK(!GetProcAddress(k,"wine_get_unix_file_name"));
    BYTE out[8] = {7,7,7,7,7,7,7,7};
    SIZE_T count=0;
    CHECK(read(0,"xyz",out+1,3,&count) && count==3);
    CHECK(!memcmp(out+1,"xyz",3) && out[0]==7 && out[4]==7);
    CHECK(read(GetCurrentProcessId(),"abc",out+1,3,&count) && count==3);
    CHECK(!read(0xffffffff,"abc",out+1,2,&count) && count==3);
    CHECK(!memcmp(out+1,"abc",3));
    STARTUPINFOW si = {0};
    PROCESS_INFORMATION pi;
    memset(&pi,0xcc,sizeof(pi));
    HANDLE token=(HANDLE)0x11;
    CHECK(!create(NULL,NULL,NULL,NULL,NULL,FALSE,0,NULL,NULL,&si,&pi,&token));
    CHECK(token==(HANDLE)0x11 && GetLastError()==ERROR_NOT_SUPPORTED);
    CHECK(*(BYTE *)&pi == 0xcc);
    CHECK(exec("",0)==ERROR_FILE_NOT_FOUND && load(NULL,NULL)==ERROR_FILE_NOT_FOUND);
    puts("PASS kernel_start");
    return 0;
}
