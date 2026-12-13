#undef _WIN32_WINNT
#include "check.h"
#include <wct.h>
#include <winsafer.h>
#include <wincrypt.h>
#define IMPORT(name) __typeof__(&name) p##name = (void *)GetProcAddress(a, #name); CHECK(p##name)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE a = LoadLibraryA("advapi32.dll");
    CHECK(a);
    IMPORT(CryptSetProvParam);
    IMPORT(SaferCreateLevel);
    IMPORT(SaferCloseLevel);
    IMPORT(SaferComputeTokenFromLevel);
    IMPORT(SaferGetPolicyInformation);
    IMPORT(SaferiIsExecutableFileType);
    IMPORT(SaferIdentifyLevel);
    IMPORT(IsTokenRestricted);
    IMPORT(OpenThreadWaitChainSession);
    IMPORT(CloseThreadWaitChainSession);
    IMPORT(GetThreadWaitChain);
    IMPORT(OpenEncryptedFileRawW);
    IMPORT(DecryptFileA);
    HWND owner=NULL;
    CHECK(pCryptSetProvParam(0,PP_CLIENT_HWND,(BYTE *)&owner,0));
    CHECK(!pCryptSetProvParam(0,PP_CLIENT_HWND,NULL,0) && GetLastError()==ERROR_INVALID_PARAMETER);
    CHECK(pSaferiIsExecutableFileType(L"local.Exe",FALSE));
    CHECK(!pSaferiIsExecutableFileType(L"local.Exe",TRUE));
    CHECK(!pSaferiIsExecutableFileType(L"local.Exe\\readme.txt",FALSE));
    DWORD levels[5],bytes=0;
    CHECK(!pSaferGetPolicyInformation(1,SaferPolicyLevelList,0,NULL,&bytes,NULL));
    CHECK(GetLastError()==ERROR_INSUFFICIENT_BUFFER && bytes==sizeof(levels));
    CHECK(pSaferGetPolicyInformation(1,SaferPolicyLevelList,bytes,levels,&bytes,NULL));
    CHECK(levels[0]==SAFER_LEVELID_DISALLOWED && levels[4]==SAFER_LEVELID_FULLYTRUSTED);
    SAFER_LEVEL_HANDLE level=NULL;
    SAFER_CODE_PROPERTIES properties={0};
    properties.cbSize=sizeof(properties);
    properties.dwCheckFlags=SAFER_CRITERIA_IMAGEPATH;
    properties.ImagePath=L"C:\\Local\\metadata.exe";
    CHECK(pSaferIdentifyLevel(1,&properties,&level,NULL) && pSaferCloseLevel(level));
    CHECK(pSaferCreateLevel(2,SAFER_LEVELID_CONSTRAINED,SAFER_LEVEL_OPEN,&level,NULL));
    DWORD result=0;
    HANDLE token=NULL;
    CHECK(pSaferComputeTokenFromLevel(level,NULL,&token,SAFER_TOKEN_COMPARE_ONLY,&result));
    CHECK(result==0xffffffff && !token);
    CHECK(pSaferComputeTokenFromLevel(level,NULL,&token,0,NULL) && token);
    CHECK(pIsTokenRestricted(token) && CloseHandle(token));
    CHECK(pSaferCloseLevel(level));
    CHECK(!pSaferCloseLevel(level) && GetLastError()==ERROR_INVALID_HANDLE);
    HWCT session=pOpenThreadWaitChainSession(0,NULL);
    CHECK(session);
    DWORD count=1;
    BOOL cycle=TRUE;
    WAITCHAIN_NODE_INFO info;
    DWORD id=GetCurrentThreadId();
    CHECK(pGetThreadWaitChain(session,0,0,id,&count,&info,&cycle));
    CHECK(count==1 && !cycle && info.ObjectType==WctThreadType && info.ObjectStatus==WctStatusRunning);
    CHECK(info.ThreadObject.ProcessId==GetCurrentProcessId() && info.ThreadObject.ThreadId==id);
    pCloseThreadWaitChainSession(session);
    CHECK(!pGetThreadWaitChain(session,0,0,id,&count,&info,&cycle) && GetLastError()==ERROR_INVALID_HANDLE);
    void *sentinel=(void *)1;
    CHECK(pOpenEncryptedFileRawW(L"C:\\Local\\missing",2,&sentinel)==ERROR_INVALID_PARAMETER && sentinel==(void *)1);
    CHECK(!pDecryptFileA(NULL,1) && GetLastError()==ERROR_INVALID_PARAMETER);
    puts("PASS services_options");
    return 0;
}
