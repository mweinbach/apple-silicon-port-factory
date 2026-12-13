// A restricted application still owns its windows. Its access to the
// desktop HWND is individually controllable through the job object.
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *grant_fn)(HANDLE,HANDLE,BOOL);
typedef HANDLE (WINAPI *new_job_fn)(LPSECURITY_ATTRIBUTES,LPCWSTR);
typedef BOOL (WINAPI *assign_fn)(HANDLE,HANDLE);
typedef BOOL (WINAPI *limit_fn)(HANDLE,JOBOBJECTINFOCLASS,LPVOID,DWORD);
typedef BOOL (WINAPI *query_fn)(HANDLE,JOBOBJECTINFOCLASS,LPVOID,DWORD,LPDWORD);
#define GET(m,n,t) ((t)(void *)GetProcAddress(m,n))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE u=LoadLibraryW(L"user32.dll"), k=LoadLibraryW(L"kernel32.dll");
    CHECK(u && k);
    grant_fn grant=GET(u,"UserHandleGrantAccess",grant_fn);
    new_job_fn create=GET(k,"CreateJobObjectW",new_job_fn);
    assign_fn assign=GET(k,"AssignProcessToJobObject",assign_fn);
    limit_fn set=GET(k,"SetInformationJobObject",limit_fn);
    query_fn query=GET(k,"QueryInformationJobObject",query_fn);
    CHECK(grant && create && assign && set && query);
    HWND app=CreateWindowExW(0,L"Static",L"App",WS_POPUP,0,0,80,35,NULL,NULL,NULL,NULL);
    HWND desktop=GetDesktopWindow();
    RECT before;
    CHECK(app && desktop && GetWindowRect(desktop,&before));
    HANDLE job=create(NULL,NULL);
    CHECK(job && !grant(desktop,job,TRUE));
    DWORD mask=JOB_OBJECT_UILIMIT_HANDLES, actual=0, used=0;
    CHECK(!set(job,JobObjectBasicUIRestrictions,&mask,3));
    CHECK(set(job,JobObjectBasicUIRestrictions,&mask,sizeof(mask)));
    CHECK(query(job,JobObjectBasicUIRestrictions,&actual,sizeof(actual),&used));
    CHECK(used==4 && actual==mask);
    CHECK(!grant(NULL,job,TRUE));
    CHECK(assign(job,GetCurrentProcess()));
    RECT rect={11,22,33,44};
    CHECK(!GetWindowRect(desktop,&rect));
    CHECK(GetLastError()==ERROR_ACCESS_DENIED && rect.left==11 && rect.bottom==44);
    CHECK(!GetDC(desktop) && GetWindowRect(app,&rect));
    CHECK(grant(desktop,job,TRUE));
    CHECK(GetWindowRect(desktop,&rect) && !memcmp(&before,&rect,sizeof(before)));
    CHECK(grant(desktop,job,FALSE) && !GetWindowRect(desktop,&rect));
    CHECK(grant(app,job,FALSE) && GetWindowRect(app,&rect));
    mask=0;
    CHECK(set(job,JobObjectBasicUIRestrictions,&mask,sizeof(mask)));
    CHECK(GetWindowRect(desktop,&rect));
    CHECK(CloseHandle(job) && DestroyWindow(app));
    puts("PASS user_desktop_job");
    return 0;
}
