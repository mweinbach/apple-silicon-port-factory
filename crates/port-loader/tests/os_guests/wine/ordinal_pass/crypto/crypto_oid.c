// Only process-local registry values and built-in typed codec addresses.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>

#define API(name) __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(module, #name); CHECK(p##name)
static BOOL WINAPI seen(DWORD encoding, LPCSTR group, LPCSTR oid, DWORD count,
                        const DWORD types[], LPCWSTR const names[], const BYTE *const data[],
                        const DWORD lengths[], void *arg)
{
    if (encoding != 1 || strcmp(group, "LocalOIDTest") || strcmp(oid, "#9123") || count != 2)
        return FALSE;
    for (DWORD i=0; i<count; i++) {
        if (types[i] == REG_BINARY && !wcscmp(names[i], L"Sample") &&
            lengths[i] == 3 && !memcmp(data[i], "abc", 3)) (*(DWORD *)arg)++;
    }
    return TRUE;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE module=LoadLibraryW(L"crypt32.dll");
    CHECK(module);
    API(CryptRegisterOIDFunction);
    API(CryptSetOIDFunctionValue);
    API(CryptGetOIDFunctionValue);
    API(CryptUnregisterOIDFunction);
    API(CryptEnumOIDFunction);
    API(CryptInitOIDFunctionSet);
    API(CryptRegisterDefaultOIDFunction);
    API(CryptUnregisterDefaultOIDFunction);
    API(CryptGetDefaultOIDDllList);
    API(CryptRegisterOIDInfo);
    API(CryptUnregisterOIDInfo);
    const char *group="LocalOIDTest", *oid=MAKEINTRESOURCEA(9123);
    CHECK(pCryptRegisterOIDFunction(1,group,oid,L"local.dll",NULL));
    CHECK(pCryptSetOIDFunctionValue(1,group,oid,L"Sample",REG_BINARY,(const BYTE *)"abc",3));
    DWORD kind=0, len=1;
    BYTE data[4]={0xa5,0xa5,0xa5,0xa5};
    CHECK(!pCryptGetOIDFunctionValue(1,group,"#9123",L"sample",&kind,data,&len));
    CHECK(GetLastError()==ERROR_MORE_DATA && kind==REG_BINARY && len==3 && data[0]==0xa5);
    CHECK(pCryptGetOIDFunctionValue(1,group,oid,L"sample",&kind,data,&len));
    CHECK(!memcmp(data,"abc",3) && data[3]==0xa5);
    DWORD count=0;
    CHECK(pCryptEnumOIDFunction(1,group,oid,0,&count,seen) && count==1);
    CHECK(pCryptUnregisterOIDFunction(1,group,oid));
    CHECK(!pCryptUnregisterOIDFunction(1,group,oid) && GetLastError()==ERROR_FILE_NOT_FOUND);

    HCRYPTOIDFUNCSET set=pCryptInitOIDFunctionSet(group,0);
    CHECK(set && pCryptRegisterDefaultOIDFunction(1,group,0,L"second.dll"));
    CHECK(pCryptRegisterDefaultOIDFunction(1,group,0,L"first.dll"));
    CHECK(!pCryptRegisterDefaultOIDFunction(1,group,1,L"FIRST.DLL") && GetLastError()==ERROR_FILE_EXISTS);
    const WCHAR expected[]=L"first.dll\0second.dll\0";
    WCHAR names[32];
    len=32;
    CHECK(pCryptGetDefaultOIDDllList(set,1,names,&len));
    CHECK(len*sizeof(WCHAR)==sizeof(expected) && !memcmp(names,expected,sizeof(expected)));
    CHECK(pCryptUnregisterDefaultOIDFunction(1,group,L"second.dll"));
    CHECK(pCryptUnregisterDefaultOIDFunction(1,group,L"first.dll"));
    CHECK(pCryptGetDefaultOIDDllList(set,1,names,&len) && len==1 && !names[0]);

    CRYPT_OID_INFO info={0};
    info.cbSize=sizeof(info);
    info.pszOID="1.2.3.4.97430.3";
    info.dwGroupId=CRYPT_ENHKEY_USAGE_OID_GROUP_ID;
    info.pwszName=L"Local OID";
    CHECK(pCryptRegisterOIDInfo(&info,CRYPT_INSTALL_OID_INFO_BEFORE_FLAG));
    CHECK(pCryptUnregisterOIDInfo(&info));
    CHECK(!pCryptUnregisterOIDInfo(&info) && GetLastError()==ERROR_FILE_NOT_FOUND);
    puts("PASS crypto_oid");
    return 0;
}
