#undef _WIN32_WINNT
#include "check.h"
typedef BOOL (WINAPI *define_fn)(DWORD,LPCSTR,LPCSTR);
typedef DWORD (WINAPI *query_fn)(LPCSTR,LPSTR,DWORD);
typedef HRESULT (WINAPI *create_fn)(COORD,HANDLE,HANDLE,DWORD,HANDLE *);
typedef HRESULT (WINAPI *resize_fn)(HANDLE,COORD);
typedef void (WINAPI *close_fn)(HANDLE);

int main(void){
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE k=LoadLibraryA("kernel32.dll"),b=LoadLibraryA("kernelbase.dll");
    CHECK(k && b);
    define_fn define=(define_fn)(void *)GetProcAddress(k,"DefineDosDeviceA");
    query_fn query=(query_fn)(void *)GetProcAddress(k,"QueryDosDeviceA");
    create_fn create=(create_fn)(void *)GetProcAddress(b,"CreatePseudoConsole");
    resize_fn resize=(resize_fn)(void *)GetProcAddress(k,"ResizePseudoConsole");
    close_fn closepc=(close_fn)(void *)GetProcAddress(b,"ClosePseudoConsole");
    CHECK(define && query && create && resize && closepc);
    char drive[]="D:", data[100];
    DWORD mask=GetLogicalDrives();
    while(drive[0]<'Z' && (mask&(1u<<(drive[0]-'A')))) drive[0]++;
    CHECK(drive[0]<'Z');
    CHECK(define(0x08,drive,"C:/Windows/"));
    CHECK(query(drive,data,sizeof(data))>0 && !strcmp(data,"\\??\\C:\\Windows\\"));
    CHECK(define(0x09,drive,"\\??\\C:\\Temp"));
    CHECK(query(drive,data,sizeof(data))>0 && !strcmp(data,"\\??\\C:\\Temp"));
    CHECK(define(0x0a,drive,NULL));
    CHECK(define(0x0e,drive,"C:/Windows/"));
    CHECK(!query(drive,data,sizeof(data)) && GetLastError()==ERROR_FILE_NOT_FOUND);
    CHECK(GetLogicalDrives()==mask);
    HANDLE in=NULL,writer=NULL,reader=NULL,out=NULL,pc=NULL;
    CHECK(CreatePipe(&in,&writer,NULL,0));
    CHECK(CreatePipe(&reader,&out,NULL,0));
    COORD ok={50,16}, changed={80,32}, bad={0,12};
    CHECK(create(bad,in,out,0,&pc)==E_INVALIDARG);
    CHECK(create(ok,in,out,0,&pc)==S_OK && pc);
    CHECK(CloseHandle(in) && CloseHandle(out));
    CHECK(resize(pc,changed)==S_OK && resize(pc,bad)==E_INVALIDARG);
    closepc(pc);
    CHECK(CloseHandle(reader) && CloseHandle(writer));
    puts("PASS kernel_dos_and_pty");
    return 0;
}
