
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <windows.h>
#include <wincrypt.h>
#include <wincred.h>
#include <dbghelp.h>
#include <oleauto.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

static void die(const char *msg) {
    fprintf(stderr, "GUEST_FAIL: %s (err=%lu)\n", msg, (unsigned long)GetLastError());
    ExitProcess(1);
}

int main(void) {
    // 1. ws2_32: getprotobyname, gethostbyname, WSAHtonl/WSANtohl, WSAEnumProtocolsA
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) die("WSAStartup");
    struct protoent *pe = getprotobyname("tcp");
    if (!pe || pe->p_proto != 6) die("getprotobyname(tcp)");
    struct hostent *he = gethostbyname("127.0.0.1");
    if (!he || he->h_length != 4 || !he->h_addr_list || !he->h_addr_list[0]) die("gethostbyname");
    if ((unsigned char)he->h_addr_list[0][0] != 127 || (unsigned char)he->h_addr_list[0][3] != 1) die("gethostbyname ip");
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) die("socket");
    u_long netl = 0, hostl = 0;
    if (WSAHtonl(s, 0x11223344u, &netl) != 0) die("WSAHtonl");
    if (WSANtohl(s, netl, &hostl) != 0 || hostl != 0x11223344u) die("WSANtohl");
    closesocket(s);
    DWORD plen = 0;
    WSAEnumProtocolsA(NULL, NULL, &plen);
    if (plen == 0) die("WSAEnumProtocolsA size");
    WSACleanup();

    // 2. crypt32: CryptBinaryToStringA, CertCompareIntegerBlob, CryptProtectData/UnprotectData
    const BYTE sample[] = "PortFactory";
    DWORD cch = 0;
    if (!CryptBinaryToStringA(sample, 11, CRYPT_STRING_BASE64 | CRYPT_STRING_NOCRLF, NULL, &cch)) die("CryptBinaryToStringA size");
    char b64[64];
    if (!CryptBinaryToStringA(sample, 11, CRYPT_STRING_BASE64 | CRYPT_STRING_NOCRLF, b64, &cch)) die("CryptBinaryToStringA");
    if (strcmp(b64, "UG9ydEZhY3Rvcnk=") != 0) die("CryptBinaryToStringA value");

    BYTE i1[] = { 0x2A };
    BYTE i2[] = { 0x2A, 0x00 };
    CRYPT_INTEGER_BLOB ib1 = { 1, i1 }, ib2 = { 2, i2 };
    if (!CertCompareIntegerBlob(&ib1, &ib2)) die("CertCompareIntegerBlob");

    DATA_BLOB inb = { 11, (BYTE*)sample };
    DATA_BLOB enc = { 0, NULL }, dec = { 0, NULL };
    LPWSTR descr = NULL;
    if (!CryptProtectData(&inb, L"guest-key", NULL, NULL, NULL, 0, &enc)) die("CryptProtectData");
    if (!CryptUnprotectData(&enc, &descr, NULL, NULL, NULL, 0, &dec)) die("CryptUnprotectData");
    if (dec.cbData != 11 || memcmp(dec.pbData, sample, 11) != 0) die("CryptUnprotectData payload");
    LocalFree(enc.pbData);
    LocalFree(dec.pbData);
    if (descr) LocalFree(descr);

    // 3. advapi32: CAPI SHA-256 + CredWriteW/CredReadW/CredFree/CredDeleteW
    HCRYPTPROV prov = 0;
    HCRYPTHASH hash = 0;
    if (!CryptAcquireContextW(&prov, NULL, NULL, PROV_RSA_AES, CRYPT_VERIFYCONTEXT)) die("CryptAcquireContextW");
    if (!CryptCreateHash(prov, CALG_SHA_256, 0, 0, &hash)) die("CryptCreateHash");
    if (!CryptHashData(hash, (const BYTE*)"abc", 3, 0)) die("CryptHashData");
    BYTE sha[32];
    DWORD shalen = 32;
    if (!CryptGetHashParam(hash, HP_HASHVAL, sha, &shalen, 0) || shalen != 32) die("CryptGetHashParam");
    if (sha[0] != 0xba || sha[1] != 0x78 || sha[31] != 0xad) die("SHA256 digest");
    CryptDestroyHash(hash);
    CryptReleaseContext(prov, 0);

    CREDENTIALW cred;
    memset(&cred, 0, sizeof(cred));
    cred.Type = CRED_TYPE_GENERIC;
    cred.TargetName = (LPWSTR)L"GuestE2E/Token";
    cred.UserName = (LPWSTR)L"player";
    cred.CredentialBlob = (LPBYTE)"tok99";
    cred.CredentialBlobSize = 5;
    cred.Persist = CRED_PERSIST_SESSION;
    if (!CredWriteW(&cred, 0)) die("CredWriteW");
    PCREDENTIALW out_cred = NULL;
    if (!CredReadW(L"GuestE2E/Token", CRED_TYPE_GENERIC, 0, &out_cred) || !out_cred) die("CredReadW");
    if (out_cred->CredentialBlobSize != 5 || memcmp(out_cred->CredentialBlob, "tok99", 5) != 0) die("CredReadW blob");
    CredFree(out_cred);
    if (!CredDeleteW(L"GuestE2E/Token", CRED_TYPE_GENERIC, 0)) die("CredDeleteW");

    // 4. dbghelp: SymInitialize / SymGetSearchPath / SymSetSearchPath / SymCleanup
    HANDLE proc = GetCurrentProcess();
    if (!SymInitialize(proc, "C:\\Syms", FALSE)) die("SymInitialize");
    char spath[64];
    if (!SymGetSearchPath(proc, spath, sizeof(spath)) || strcmp(spath, "C:\\Syms") != 0) die("SymGetSearchPath");
    if (!SymCleanup(proc)) die("SymCleanup");

    // 5. kernel32: custom HeapCreate / HeapAlloc / HeapWalk / HeapDestroy + GetThreadTimes
    HANDLE h = HeapCreate(0, 0, 0);
    if (!h) die("HeapCreate");
    void *blk = HeapAlloc(h, HEAP_ZERO_MEMORY, 96);
    if (!blk) die("HeapAlloc");
    PROCESS_HEAP_ENTRY ent;
    memset(&ent, 0, sizeof(ent));
    int count = 0;
    while (HeapWalk(h, &ent)) {
        if (ent.lpData == blk && ent.cbData == 96) count++;
    }
    if (count != 1) die("HeapWalk");
    if (!HeapDestroy(h)) die("HeapDestroy");

    FILETIME ftC, ftE, ftK, ftU;
    if (!GetThreadTimes(GetCurrentThread(), &ftC, &ftE, &ftK, &ftU)) die("GetThreadTimes");
    ULONG64 cyc = 0;
    if (!QueryThreadCycleTime(GetCurrentThread(), &cyc)) die("QueryThreadCycleTime");

    // 6. user32: SPI_GETNONCLIENTMETRICS (verify real MinGW struct field offsets for A and W)
    NONCLIENTMETRICSA ncm;
    memset(&ncm, 0, sizeof(ncm));
    ncm.cbSize = sizeof(ncm);
    if (!SystemParametersInfoA(SPI_GETNONCLIENTMETRICS, sizeof(ncm), &ncm, 0)) die("SPI_GETNONCLIENTMETRICS A");
    if (ncm.iBorderWidth != 1 || ncm.iScrollWidth != 17 || ncm.iCaptionWidth != 36) die("NCM A ints");
    if (ncm.iSmCaptionWidth != 22 || ncm.iSmCaptionHeight != 22) die("NCM A smCaption");
    if (ncm.iMenuWidth != 19 || ncm.iMenuHeight != 19) die("NCM A menu");
    if (ncm.lfCaptionFont.lfHeight != -12 || strcmp(ncm.lfCaptionFont.lfFaceName, "Segoe UI") != 0) die("NCM A lfCaptionFont");
    if (strcmp(ncm.lfSmCaptionFont.lfFaceName, "Segoe UI") != 0) die("NCM A lfSmCaptionFont");
    if (strcmp(ncm.lfMenuFont.lfFaceName, "Segoe UI") != 0) die("NCM A lfMenuFont");
    if (strcmp(ncm.lfStatusFont.lfFaceName, "Segoe UI") != 0) die("NCM A lfStatusFont");
    if (strcmp(ncm.lfMessageFont.lfFaceName, "Segoe UI") != 0) die("NCM A lfMessageFont");
    if (ncm.iPaddedBorderWidth != 4) die("NCM A iPaddedBorderWidth");

    NONCLIENTMETRICSW ncmw;
    memset(&ncmw, 0, sizeof(ncmw));
    ncmw.cbSize = sizeof(ncmw);
    if (!SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, sizeof(ncmw), &ncmw, 0)) die("SPI_GETNONCLIENTMETRICS W");
    if (ncmw.iSmCaptionWidth != 22 || ncmw.iMenuWidth != 19 || ncmw.iPaddedBorderWidth != 4) die("NCM W ints");
    if (ncmw.lfCaptionFont.lfHeight != -12 || wcscmp(ncmw.lfCaptionFont.lfFaceName, L"Segoe UI") != 0) die("NCM W lfCaptionFont");
    if (wcscmp(ncmw.lfMessageFont.lfFaceName, L"Segoe UI") != 0) die("NCM W lfMessageFont");

    // 7. oleaut32: VariantChangeType + VariantCopy / VariantCopyInd / VariantClear (no double free)
    VARIANT v1, v2;
    VariantInit(&v1);
    VariantInit(&v2);
    V_VT(&v1) = VT_I4;
    V_I4(&v1) = 123;
    if (VariantChangeType(&v2, &v1, 0, VT_BSTR) != S_OK) die("VariantChangeType BSTR");
    if (VariantChangeType(&v2, &v2, 0, VT_R8) != S_OK) die("VariantChangeType R8");
    if (V_R8(&v2) != 123.0) die("VariantChangeType value");
    VariantClear(&v2);

    SAFEARRAY *psa = SafeArrayCreateVector(VT_I4, 0, 2);
    if (!psa) die("SafeArrayCreateVector");
    LONG sa_i0 = 0, sa_i1 = 1, a0 = 11, a1 = 22;
    SafeArrayPutElement(psa, &sa_i0, &a0);
    SafeArrayPutElement(psa, &sa_i1, &a1);
    VARIANT va1, va2;
    VariantInit(&va1);
    VariantInit(&va2);
    V_VT(&va1) = VT_ARRAY | VT_I4;
    V_ARRAY(&va1) = psa;
    if (VariantCopy(&va2, &va1) != S_OK) die("VariantCopy SAFEARRAY");
    if (V_ARRAY(&va2) == V_ARRAY(&va1)) die("VariantCopy aliased SAFEARRAY");
    VariantClear(&va1);
    LONG got1 = 0;
    if (SafeArrayGetElement(V_ARRAY(&va2), &sa_i1, &got1) != S_OK || got1 != 22) die("SafeArrayGetElement after clear");
    VariantClear(&va2);

    LONG byref_val = 555;
    VARIANT vr, vind;
    VariantInit(&vr);
    VariantInit(&vind);
    V_VT(&vr) = VT_BYREF | VT_I4;
    V_I4REF(&vr) = &byref_val;
    if (VariantCopyInd(&vind, &vr) != S_OK || V_VT(&vind) != VT_I4 || V_I4(&vind) != 555) die("VariantCopyInd");
    VariantClear(&vr);
    VariantClear(&vind);

    printf("GUEST_WIN32_PASS\n");
    fflush(stdout);
    return 0;
}
