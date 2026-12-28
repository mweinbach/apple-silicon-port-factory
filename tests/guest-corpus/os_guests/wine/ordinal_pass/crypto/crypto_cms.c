// Guest-only detached signatures, recipient encryption and signed CTLs.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#define API(name) __typeof__(&name) p##name=(__typeof__(&name))(void *)GetProcAddress(c,#name); CHECK(p##name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE c=LoadLibraryW(L"crypt32.dll");
    CHECK(c);
    API(CertCreateSelfSignCertificate);
    API(CertFreeCertificateContext);
    API(CryptAcquireCertificatePrivateKey);
    API(CryptSignMessage);
    API(CryptVerifyDetachedMessageSignature);
    API(CryptMsgOpenToDecode);
    API(CryptMsgUpdate);
    API(CryptMsgGetAndVerifySigner);
    API(CryptMsgClose);
    API(CryptEncryptMessage);
    API(CryptMsgEncodeAndSignCTL);
    API(CertOpenStore);
    API(CertAddEncodedCTLToStore);
    API(CertVerifyCTLUsage);
    API(CertFreeCTLContext);
    API(CertCloseStore);
    BYTE subject[]={0x30,0};
    CERT_NAME_BLOB name={sizeof(subject),subject};
    PCCERT_CONTEXT cert=pCertCreateSelfSignCertificate(0,&name,0,NULL,NULL,NULL,NULL,NULL);
    CHECK(cert);
    const DWORD encoding=X509_ASN_ENCODING|PKCS_7_ASN_ENCODING;
    CRYPT_SIGN_MESSAGE_PARA p={.cbSize=sizeof(p),.dwMsgEncodingType=encoding,.pSigningCert=cert,
        .HashAlgorithm={.pszObjId=szOID_NIST_sha256},.cMsgCert=1,.rgpMsgCert=&cert};
    BYTE part[]="hello ",end[]="world";
    const BYTE *chunks[]={part,end};
    DWORD sizes[]={sizeof(part)-1,sizeof(end)-1};
    DWORD len=0;
    BYTE msg[4096];
    CHECK(pCryptSignMessage(&p,TRUE,2,chunks,sizes,NULL,&len) && len<sizeof(msg));
    CHECK(pCryptSignMessage(&p,TRUE,2,chunks,sizes,msg,&len));
    CRYPT_VERIFY_MESSAGE_PARA v={.cbSize=sizeof(v),.dwMsgAndCertEncodingType=encoding};
    PCCERT_CONTEXT out=NULL;
    CHECK(pCryptVerifyDetachedMessageSignature(&v,0,msg,len,2,chunks,sizes,&out));
    CHECK(out && out->cbCertEncoded==cert->cbCertEncoded);
    CHECK(pCertFreeCertificateContext(out));
    part[0]^=1;
    CHECK(!pCryptVerifyDetachedMessageSignature(&v,0,msg,len,2,chunks,sizes,&out));
    CHECK(!out);
    part[0]^=1;
    len=sizeof(msg);
    CHECK(pCryptSignMessage(&p,FALSE,1,chunks,sizes,msg,&len));
    HCRYPTMSG decoded=pCryptMsgOpenToDecode(encoding,0,0,0,NULL,NULL);
    CHECK(decoded && pCryptMsgUpdate(decoded,msg,len,TRUE));
    DWORD index=42;
    CHECK(!pCryptMsgGetAndVerifySigner(decoded,0,NULL,CMSG_TRUSTED_SIGNER_FLAG,&out,&index));
    CHECK(pCryptMsgGetAndVerifySigner(decoded,0,NULL,0,&out,&index) && out && !index);
    CHECK(pCertFreeCertificateContext(out) && pCryptMsgClose(decoded));
    CRYPT_ENCRYPT_MESSAGE_PARA enc={.cbSize=sizeof(enc),.dwMsgEncodingType=encoding,
        .ContentEncryptionAlgorithm={.pszObjId=szOID_NIST_AES256_CBC}};
    len=sizeof(msg);
    CHECK(pCryptEncryptMessage(&enc,1,&cert,part,sizes[0],msg,&len));
    CHECK(len>256 && msg[0]==0x30);
    CHECK(!pCryptEncryptMessage(&enc,0,NULL,part,sizes[0],msg,&len));

    HCRYPTPROV provider=0;
    DWORD spec=0;
    BOOL owned=TRUE;
    CHECK(pCryptAcquireCertificatePrivateKey(cert,CRYPT_ACQUIRE_CACHE_FLAG,NULL,&provider,&spec,&owned));
    CHECK(provider && !owned);
    CMSG_SIGNER_ENCODE_INFO signer={.cbSize=sizeof(signer),.pCertInfo=cert->pCertInfo,
        .hCryptProv=provider,.dwKeySpec=spec,.HashAlgorithm={.pszObjId=szOID_NIST_sha256}};
    CERT_BLOB raw={cert->cbCertEncoded,cert->pbCertEncoded};
    CMSG_SIGNED_ENCODE_INFO env={.cbSize=sizeof(env),.cSigners=1,.rgSigners=&signer,
        .cCertEncoded=1,.rgCertEncoded=&raw};
    BYTE ident[]={1,2,3};
    CTL_ENTRY entry={.SubjectIdentifier={sizeof(ident),ident}};
    CTL_INFO ctl={.ThisUpdate=cert->pCertInfo->NotBefore,.NextUpdate=cert->pCertInfo->NotAfter,
        .SubjectAlgorithm={.pszObjId=szOID_OIWSEC_sha1},.cCTLEntry=1,.rgCTLEntry=&entry};
    CTL_ANY_SUBJECT_INFO target={.SubjectAlgorithm={.pszObjId=szOID_OIWSEC_sha1},
        .SubjectIdentifier={sizeof(ident),ident}};
    HCERTSTORE store=pCertOpenStore(CERT_STORE_PROV_MEMORY,0,0,0,NULL);
    CHECK(store);
    len=sizeof(msg);
    CHECK(pCryptMsgEncodeAndSignCTL(encoding,&ctl,&env,0,msg,&len));
    CHECK(pCertAddEncodedCTLToStore(store,encoding,msg,len,CERT_STORE_ADD_ALWAYS,NULL));
    CTL_VERIFY_USAGE_PARA vp={.cbSize=sizeof(vp),.cCtlStore=1,.rghCtlStore=&store};
    PCCTL_CONTEXT list=NULL;
    CTL_VERIFY_USAGE_STATUS vs={.cbSize=sizeof(vs),.ppCtl=&list,.ppSigner=&out};
    CHECK(pCertVerifyCTLUsage(encoding,CTL_ANY_SUBJECT_TYPE,&target,&ctl.SubjectUsage,0,&vp,&vs));
    CHECK(!vs.dwError && list && out && !vs.dwCtlEntryIndex && !vs.dwSignerIndex);
    CHECK(pCertFreeCTLContext(list) && pCertFreeCertificateContext(out));
    CHECK(!pCertVerifyCTLUsage(encoding,CTL_ANY_SUBJECT_TYPE,&target,&ctl.SubjectUsage,
                              CERT_VERIFY_TRUSTED_SIGNERS_FLAG,&vp,&vs));
    CHECK(vs.dwError==(DWORD)CRYPT_E_NO_TRUSTED_SIGNER && !out && !list);
    ident[0]^=1;
    CHECK(!pCertVerifyCTLUsage(encoding,CTL_ANY_SUBJECT_TYPE,&target,&ctl.SubjectUsage,0,&vp,&vs));
    CHECK(vs.dwError==(DWORD)CRYPT_E_NOT_IN_CTL);
    CHECK(pCertCloseStore(store,0));
    CHECK(pCertFreeCertificateContext(cert));
    puts("PASS crypto_cms");
    return 0;
}
