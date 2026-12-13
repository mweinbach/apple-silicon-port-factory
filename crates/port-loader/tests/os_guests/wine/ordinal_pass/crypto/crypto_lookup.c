// No trust decision is implied by locating a certificate chain or SIP table.
#undef _WIN32_WINNT
#include "check.h"
#define CERT_CHAIN_FIND_BY_ISSUER_PARA_HAS_EXTRA_FIELDS
#include <wincrypt.h>
#include <mssip.h>
#define API(name) __typeof__(&name) p##name=(__typeof__(&name))(void *)GetProcAddress(c,#name); CHECK(p##name)

static BOOL WINAPI filter(PCCERT_CONTEXT cert, void *argument) {
    DWORD *seen=argument;
    ++*seen;
    return cert && cert->pCertInfo && *seen>=2;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE c=LoadLibraryW(L"crypt32.dll");
    CHECK(c);
    API(CryptSIPLoad);
    API(CryptSIPAddProvider);
    API(CryptSIPRemoveProvider);
    API(CertCreateSelfSignCertificate);
    API(CertFreeCertificateContext);
    API(CertOpenStore);
    API(CertAddCertificateContextToStore);
    API(CertFindChainInStore);
    API(CertFreeCertificateChain);
    API(CertCloseStore);
    GUID image={0xc689aab8,0x8e78,0x11d0,{0x8c,0x47,0,0xc0,0x4f,0xc2,0x95,0xee}};
    SIP_DISPATCH_INFO table={.cbSize=sizeof(table)};
    CHECK(pCryptSIPLoad(&image,0,&table));
    CHECK(!table.hSIP && table.pfGet && table.pfPut && table.pfCreate && table.pfVerify && table.pfRemove);
    CHECK(!table.pfVerify(NULL,NULL));
    CHECK(!pCryptSIPRemoveProvider(&image) && GetLastError()==ERROR_ACCESS_DENIED);
    image.Data1^=0xc3b90ee1;
    pCryptSIPVerifyIndirectData saved=table.pfVerify;
    CHECK(!pCryptSIPLoad(&image,0,&table) && GetLastError()==(DWORD)TRUST_E_SUBJECT_FORM_UNKNOWN);
    CHECK(table.pfVerify==saved);
    SIP_ADD_NEWPROVIDER request={.cbStruct=sizeof(request),.pgSubject=&image,.pwszDLLFileName=L"unavailable.dll",
        .pwszGetFuncName=L"get",.pwszPutFuncName=L"put",.pwszCreateFuncName=L"create",.pwszVerifyFuncName=L"verify",
        .pwszRemoveFuncName=L"remove",.pwszIsFunctionName=L"file",.pwszIsFunctionNameFmt2=L"file2"};
    CHECK(pCryptSIPAddProvider(&request));
    CHECK(!pCryptSIPLoad(&image,0,&table));
    CHECK(pCryptSIPRemoveProvider(&image));
    CHECK(!pCryptSIPRemoveProvider(&image) && GetLastError()==ERROR_FILE_NOT_FOUND);
    HCERTSTORE store=pCertOpenStore(CERT_STORE_PROV_MEMORY,0,0,0,NULL);
    CHECK(store);
    BYTE raw[]={0x30,0};
    CERT_NAME_BLOB name={sizeof(raw),raw};
    PCCERT_CONTEXT cert=pCertCreateSelfSignCertificate(0,&name,0,NULL,NULL,NULL,NULL,NULL);
    CHECK(cert);
    CHECK(pCertAddCertificateContextToStore(store,cert,CERT_STORE_ADD_ALWAYS,NULL));
    CHECK(pCertFreeCertificateContext(cert));
    DWORD seen=0,index=9,element=9;
    CERT_CHAIN_FIND_BY_ISSUER_PARA search={.cbSize=sizeof(search),.dwKeySpec=AT_SIGNATURE,
        .cIssuer=1,.rgIssuer=&name,.pfnFindCallback=filter,.pvFindArg=&seen,
        .pdwIssuerChainIndex=&index,.pdwIssuerElementIndex=&element};
    DWORD flags=CERT_CHAIN_FIND_BY_ISSUER_COMPARE_KEY_FLAG;
    CHECK(!pCertFindChainInStore(store,1,flags,CERT_CHAIN_FIND_BY_ISSUER,&search,NULL));
    CHECK(seen==1 && index==9 && element==9);
    PCCERT_CHAIN_CONTEXT found=pCertFindChainInStore(store,1,flags,CERT_CHAIN_FIND_BY_ISSUER,&search,NULL);
    CHECK(found && seen==2 && !index && element==1);
    CHECK(found->TrustStatus.dwErrorStatus!=0);
    CHECK(!pCertFindChainInStore(store,1,flags,CERT_CHAIN_FIND_BY_ISSUER,&search,found));
    CHECK(GetLastError()==(DWORD)CRYPT_E_NOT_FOUND && seen==2);
    search.dwKeySpec=AT_KEYEXCHANGE;
    CHECK(!pCertFindChainInStore(store,1,flags,CERT_CHAIN_FIND_BY_ISSUER,&search,NULL));
    CHECK(pCertCloseStore(store,0));
    puts("PASS crypto_lookup");
    return 0;
}
