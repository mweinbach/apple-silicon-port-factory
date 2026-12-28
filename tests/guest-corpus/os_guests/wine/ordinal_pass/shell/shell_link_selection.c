// SHCreateLinks consumes a CIDA, serializes an IDList and returns a new PIDL.
#undef _WIN32_WINNT
#include "check.h"

typedef void *(WINAPI *pidl_fn)(LPCWSTR);
typedef const void *(WINAPI *child_fn)(const void *, const void *);
typedef BOOL (WINAPI *path_fn)(const void *, LPWSTR);
typedef void (WINAPI *free_fn)(void *);
typedef HRESULT (WINAPI *object_fn)(const void *,UINT,const void *const *,void *,const void *,void **);
typedef HRESULT (WINAPI *link_fn)(HWND,LPCSTR,void *,UINT,void **);
typedef HRESULT (WINAPI *properties_fn)(void *,DWORD);
typedef ULONG (WINAPI *release_fn)(void *);
typedef BOOL (WINAPI *equal_fn)(const void *,const void *);
static const GUID data_object = {0x10e,0,0,{0xc0,0,0,0,0,0,0,0x46}};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    CHECK(shell);
    pidl_fn pidl = (pidl_fn)GetProcAddress(shell, "SHSimpleIDListFromPath");
    child_fn relative = (child_fn)GetProcAddress(shell, "ILFindChild");
    path_fn decode = (path_fn)GetProcAddress(shell, "SHGetPathFromIDListW");
    free_fn release = (free_fn)GetProcAddress(shell, "ILFree");
    object_fn create = (object_fn)GetProcAddress(shell, "SHCreateDataObject");
    link_fn link_item = (link_fn)GetProcAddress(shell, MAKEINTRESOURCEA(172));
    properties_fn properties = (properties_fn)GetProcAddress(shell, MAKEINTRESOURCEA(716));
    equal_fn equal = (equal_fn)GetProcAddress(shell, "ILIsEqual");
    CHECK(pidl && relative && decode && release && create && link_item && properties && equal);
    CHECK(!GetProcAddress(shell, "SHCreateLinks") && !GetProcAddress(shell, "#172"));
    char temp[MAX_PATH], dir[MAX_PATH], target[MAX_PATH];
    WCHAR wdir[MAX_PATH], wtarget[MAX_PATH], result[MAX_PATH];
    DWORD n = GetTempPathA(MAX_PATH, temp);
    CHECK(n && n < MAX_PATH - 40);
    CHECK(GetTempFileNameA(temp, "slk", 0, dir));
    CHECK(DeleteFileA(dir) && CreateDirectoryA(dir, NULL));
    CHECK(strlen(dir) < MAX_PATH - 20);
    strcpy(target, dir);
    strcat(target, "\\source.txt");
    HANDLE file = CreateFileA(target, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD written = 0;
    CHECK(file != INVALID_HANDLE_VALUE && WriteFile(file, "note", 4, &written, NULL) && written == 4);
    CHECK(CloseHandle(file));
    CHECK(MultiByteToWideChar(CP_UTF8,0,dir,-1,wdir,MAX_PATH));
    CHECK(MultiByteToWideChar(CP_UTF8,0,target,-1,wtarget,MAX_PATH));
    void *parent = pidl(wdir), *absolute = pidl(wtarget);
    CHECK(parent && absolute);
    const void *child = relative(parent,absolute);
    void *object = NULL, *out = (void *)0x1234;
    CHECK(child && create(parent,1,&child,NULL,&data_object,&object) == S_OK && object);
    CHECK(properties(object,1) == E_INVALIDARG);
    CHECK(link_item(NULL,dir,object,4,&out) == E_INVALIDARG && out == (void *)0x1234);
    CHECK(link_item(NULL,dir,object,0,&out) == S_OK && out && out != (void *)0x1234);
    CHECK(decode(out,result) && wcsncmp(result,wdir,wcslen(wdir)) == 0);
    file = CreateFileW(result, GENERIC_READ, FILE_SHARE_READ,NULL,OPEN_EXISTING,0,NULL);
    BYTE bytes[4096];
    DWORD count = 0;
    CHECK(file != INVALID_HANDLE_VALUE && ReadFile(file,bytes,sizeof(bytes),&count,NULL));
    CHECK(CloseHandle(file) && count >= 84 && bytes[0] == 0x4c && (bytes[20] & 1));
    CHECK(bytes[52] == 4 && bytes[60] == 1);
    DWORD list = bytes[76] | ((DWORD)bytes[77]<<8);
    CHECK(list + 82 == count && equal(bytes + 78, absolute));
    CHECK(((release_fn)(*(void ***)object)[2])(object) == 0);
    release(out); release(absolute); release(parent);
    CHECK(DeleteFileW(result) && DeleteFileA(target) && RemoveDirectoryA(dir));
    puts("PASS shell_link_selection");
    return 0;
}
