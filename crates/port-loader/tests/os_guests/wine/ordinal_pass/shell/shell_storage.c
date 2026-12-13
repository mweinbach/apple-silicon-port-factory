// Verify guest-only RecentDocs, known-folder redirects, PIDL input and failure outputs.
#undef _WIN32_WINNT
#include "check.h"
#include <shellapi.h>
#include <shlobj.h>
#include <shlwapi.h>

_Static_assert(sizeof(SHQUERYRBINFO)==24, "SHQUERYRBINFO");
#define FN(module, f) __typeof__(&f) p##f = (void *)GetProcAddress(module, #f); CHECK(p##f)
static const GUID recent_id = {0xae50c081,0xebd2,0x438a,{0x86,0x55,0x8a,0x09,0x2e,0x34,0x98,0x7a}};
static const WCHAR recent_key[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\RecentDocs";

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shell = LoadLibraryW(L"shell32.dll"), storage = LoadLibraryW(L"windows.storage.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll"), light = LoadLibraryW(L"shlwapi.dll");
    CHECK(shell && storage && advapi && light);
    FN(shell,SHQueryRecycleBinW); FN(shell,SHEmptyRecycleBinA); FN(shell,SHIsFileAvailableOffline);
    FN(shell,SHAddToRecentDocs); FN(shell,ILFree); FN(shell,SHGetFolderPathW);
    FN(storage,SHSetFolderPathW); FN(storage,SHSetKnownFolderPath);
    FN(storage,ILLoadFromStreamEx); FN(storage,SHTestTokenMembership); FN(light,SHCreateMemStream);
    CHECK((void *)GetProcAddress(storage,MAKEINTRESOURCEA(245)) == (void *)pSHTestTokenMembership);
    CHECK((void *)GetProcAddress(storage,MAKEINTRESOURCEA(846)) == (void *)pILLoadFromStreamEx);
    CHECK(pSHTestTokenMembership(NULL,DOMAIN_ALIAS_RID_USERS));
    CHECK(!pSHTestTokenMembership(NULL,DOMAIN_ALIAS_RID_ADMINS));
    DWORD state = 97;
    CHECK(pSHIsFileAvailableOffline(L"C:\\file",&state)==E_INVALIDARG && state==97);
    CHECK(pSHIsFileAvailableOffline(L"\\\\server\\share\\file",&state)==E_FAIL && state==97);
    SHQUERYRBINFO info = {0};
    info.cbSize = sizeof(info); info.i64Size = 37; info.i64NumItems = 51;
    CHECK(pSHQueryRecycleBinW(L"invalid",&info) == E_INVALIDARG);
    CHECK(info.i64Size == 37 && info.i64NumItems == 51);
    CHECK(pSHEmptyRecycleBinA(NULL,"invalid",0xf0) == E_INVALIDARG);
    const BYTE raw[] = {2,0,0,0,4,0,8,0,0,0};
    IStream *stream = pSHCreateMemStream(raw, sizeof(raw));
    PIDLIST_ABSOLUTE pidl = (PIDLIST_ABSOLUTE)(UINT_PTR)1;
    CHECK(stream && pILLoadFromStreamEx(stream,&pidl)==S_OK && pidl && !pidl->mkid.cb);
    pILFree(pidl);
    pidl = (PIDLIST_ABSOLUTE)(UINT_PTR)1;
    CHECK(pILLoadFromStreamEx(stream,&pidl)==E_FAIL && !pidl);
    stream->lpVtbl->Release(stream);

    FN(advapi,RegCreateKeyExW); FN(advapi,RegOverridePredefKey); FN(advapi,RegCloseKey);
    FN(advapi,RegDeleteTreeW); FN(advapi,RegGetValueW);
    WCHAR temp[MAX_PATH],dir[MAX_PATH],recent[MAX_PATH],doc[MAX_PATH],link[MAX_PATH],buf[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH,temp);
    CHECK(n && n<MAX_PATH-40 && GetTempFileNameW(temp,L"srd",0,dir));
    CHECK(wcslen(dir)<MAX_PATH-32 && DeleteFileW(dir) && CreateDirectoryW(dir,NULL));
    wcscpy(recent,dir); wcscat(recent,L"\\Recent");
    wcscpy(doc,dir); wcscat(doc,L"\\record.txt");
    wcscpy(link,recent); wcscat(link,L"\\record.txt.lnk");
    CHECK(CreateDirectoryW(recent,NULL));
    HANDLE file = CreateFileW(doc,GENERIC_WRITE,0,NULL,CREATE_NEW,0,NULL);
    CHECK(file!=INVALID_HANDLE_VALUE && CloseHandle(file));
    HKEY key = NULL; DWORD how = 0;
    WCHAR subkey[MAX_PATH];
    wcscpy(subkey,L"Software\\ShellStorageProbe-");
    const WCHAR *leaf = wcsrchr(dir,L'\\');
    CHECK(leaf && wcslen(leaf)<MAX_PATH-40);
    wcscat(subkey,leaf+1);
    CHECK(!pRegCreateKeyExW(HKEY_CURRENT_USER,subkey,0,NULL,REG_OPTION_VOLATILE,KEY_ALL_ACCESS,NULL,&key,&how));
    CHECK(how==REG_CREATED_NEW_KEY && !pRegOverridePredefKey(HKEY_CURRENT_USER,key));
    CHECK(pSHSetFolderPathW(CSIDL_RECENT,NULL,3,dir) == E_INVALIDARG);
    HRESULT status = pSHSetKnownFolderPath(&recent_id,KF_FLAG_DONT_UNEXPAND,NULL,recent);
    if (status != S_OK) fprintf(stderr, "SHSetKnownFolderPath 0x%08lx\n", (unsigned long)status);
    CHECK(status == S_OK);
    CHECK(pSHGetFolderPathW(NULL,CSIDL_RECENT,NULL,0,buf) == S_OK && !wcscmp(buf,recent));
    pSHAddToRecentDocs(SHARD_PATHW,doc);
    DWORD size = sizeof(buf);
    CHECK(!pRegGetValueW(HKEY_CURRENT_USER,recent_key,L"MRUList",RRF_RT_REG_SZ,NULL,buf,&size));
    CHECK(size==4 && !wcscmp(buf,L"a"));
    CHECK(GetFileAttributesW(link)!=INVALID_FILE_ATTRIBUTES);
    pSHAddToRecentDocs(0,NULL);
    size = sizeof(buf);
    CHECK(pRegGetValueW(HKEY_CURRENT_USER,recent_key,L"MRUList",RRF_RT_REG_SZ,NULL,buf,&size)==ERROR_FILE_NOT_FOUND);
    CHECK(!pRegOverridePredefKey(HKEY_CURRENT_USER,NULL) && !pRegCloseKey(key));
    CHECK(!pRegDeleteTreeW(HKEY_CURRENT_USER,subkey));
    CHECK(DeleteFileW(link) && DeleteFileW(doc) && RemoveDirectoryW(recent) && RemoveDirectoryW(dir));
    puts("PASS shell_storage");
    return 0;
}
