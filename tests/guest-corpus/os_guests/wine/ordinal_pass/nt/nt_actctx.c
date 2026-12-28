#undef _WIN32_WINNT
#include "check.h"

typedef LONG (WINAPI *create_t)(HANDLE *, const ACTCTXW *);
typedef LONG (WINAPI *activate_t)(ULONG,HANDLE,ULONG_PTR *);
typedef void (WINAPI *release_t)(HANDLE);
typedef BYTE (WINAPI *is_active_t)(HANDLE);
typedef LONG (WINAPI *query_t)(ULONG, void *, SIZE_T, SIZE_T *);
typedef LONG (WINAPI *settings_t)(ULONG, HANDLE, const WCHAR *, const WCHAR *, WCHAR *, SIZE_T, SIZE_T *);
typedef struct { USHORT len, max; WCHAR *data; } us;
typedef LONG (WINAPI *find_t)(ULONG, const GUID *, ULONG, const us *, ACTCTX_SECTION_KEYED_DATA *);
typedef LONG (WINAPI *zombie_t)(HANDLE);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    create_t create = (create_t)(void *)GetProcAddress(nt, "RtlCreateActivationContext");
    activate_t activate = (activate_t)(void *)GetProcAddress(nt, "RtlActivateActivationContext");
    release_t release = (release_t)(void *)GetProcAddress(nt, "RtlReleaseActivationContext");
    is_active_t active = (is_active_t)(void *)GetProcAddress(nt, "RtlIsActivationContextActive");
    query_t query = (query_t)(void *)GetProcAddress(nt, "RtlQueryInformationActiveActivationContext");
    settings_t settings = (settings_t)(void *)GetProcAddress(nt, "RtlQueryActivationContextApplicationSettings");
    find_t find = (find_t)(void *)GetProcAddress(nt, "RtlFindActivationContextSectionString");
    zombie_t zombie = (zombie_t)(void *)GetProcAddress(nt, "RtlZombifyActivationContext");
    CHECK(create && activate && release && active && query && settings && find && zombie);

    static const char xml[] =
        "<assembly xmlns=\"urn:schemas-microsoft-com:asm.v1\" manifestVersion=\"1.0\">"
        "<assemblyIdentity type=\"win32\" name=\"Probe\" version=\"1.0.0.0\"/>"
        "<file name=\"resource.dll\"/>"
        "<application xmlns=\"urn:schemas-microsoft-com:asm.v3\"><windowsSettings>"
        "<dpiAware xmlns=\"http://schemas.microsoft.com/SMI/2005/WindowsSettings\">true</dpiAware>"
        "</windowsSettings></application></assembly>";
    WCHAR dir[MAX_PATH], path[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, dir));
    CHECK(GetTempFileNameW(dir,L"nta",0,path));
    HANDLE f = CreateFileW(path,GENERIC_WRITE,0,NULL,TRUNCATE_EXISTING,0,NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    DWORD wrote;
    CHECK(WriteFile(f,xml,(DWORD)strlen(xml),&wrote,NULL) && wrote == strlen(xml));
    CHECK(CloseHandle(f));
    ACTCTXW desc = {0};
    desc.cbSize = sizeof(desc);
    HANDLE ctx = (HANDLE)17;
    CHECK((ULONG)create(&ctx,&desc) == 0xc000000d && ctx == (HANDLE)17);
    desc.lpSource = path;
    SetLastError(0x8765);
    LONG status = create(&ctx,&desc);
    DWORD error = GetLastError();
    CHECK(DeleteFileW(path));
    CHECK(status == 0 && ctx && error == 0x8765);
    ULONG_PTR cookie;
    CHECK(!active(ctx) && !activate(0,ctx,&cookie) && active(ctx));
    HANDLE other = NULL;
    CHECK(GetCurrentActCtx(&other) && other == ctx);
    release(other);
    BYTE basic[17] = {0};
    SIZE_T size = 0;
    CHECK((ULONG)query(1,basic + 1,15,&size) == 0xc0000023 && size == 16 && basic[1] == 0);
    CHECK(query(1,basic + 1,size,&size) == 0);
    memcpy(&other,basic + 1,sizeof(other));
    CHECK(other == ctx);
    release(other);
    WCHAR answer[6] = {0xbeef,0,0,0,0,0xcdef};
    CHECK((ULONG)settings(0,ctx,NULL,L"dpiAware",answer,4,&size)==0xc0000023 && size == 5 && answer[0] == 0xbeef);
    CHECK(!settings(0,ctx,NULL,L"dpiAware",answer,5,&size) && !wcscmp(answer,L"true") && answer[5] == 0xcdef);
    ACTCTX_SECTION_KEYED_DATA data = {0};
    data.cbSize = sizeof(data);
    WCHAR name[] = L"RESOURCE.DLL";
    us key = {sizeof(name)-2,sizeof(name),name};
    CHECK(!find(1,NULL,2,&key,&data));
    CHECK(data.hActCtx == ctx && data.ulAssemblyRosterIndex == 1 && data.ulLength == 20);
    release(data.hActCtx);
    CHECK(DeactivateActCtx(0,cookie) && !active(ctx));
    CHECK(zombie(ctx)==0 && (ULONG)activate(0,ctx,&cookie) == 0xc0150007);
    release(ctx);
    puts("PASS nt_actctx");
    return 0;
}
