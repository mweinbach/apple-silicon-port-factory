// Dynamic Win64 guest test for retail Windows x64 cryptdll.dll Kerberos
// cryptography exports replacing all 11 Wine 12 stub rows:
//   CDBuildIntegrityVect, CDBuildVect, CDFindCommonCSystem,
//   CDFindCommonCSystemWithKey, CDGenerateRandomBits, CDLocateCSystem,
//   CDLocateCheckSum, CDLocateRng, CDRegisterCSystem, CDRegisterCheckSum,
//   CDRegisterRng
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

typedef LONG NTSTATUS_T;

#define ST_SUCCESS               ((NTSTATUS_T)0x00000000L)
#define ST_UNSUCCESSFUL          ((NTSTATUS_T)0xC0000001L)
#define ST_NOT_IMPLEMENTED       ((NTSTATUS_T)0xC0000002L)
#define ST_INVALID_PARAMETER     ((NTSTATUS_T)0xC000000DL)
#define ST_BUFFER_TOO_SMALL      ((NTSTATUS_T)0xC0000023L)
#define ST_INSUFFICIENT_RES      ((NTSTATUS_T)0xC000009AL)
#define ST_ETYPE_NOT_SUPPORTED   ((NTSTATUS_T)0x80080341L)
#define ST_CKSUM_NOT_SUPPORTED   ((NTSTATUS_T)0x80080342L)
#define ST_MESSAGE_ALTERED       ((NTSTATUS_T)0x8009030FL)

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    ULONG  Pad;
    const WCHAR *Buffer;
} TEST_UNICODE_STRING;
_Static_assert(sizeof(TEST_UNICODE_STRING) == 16, "UNICODE_STRING size");

typedef NTSTATUS_T (WINAPI *fn_ecrypt_init)(const BYTE *, ULONG, ULONG, void **);
typedef NTSTATUS_T (WINAPI *fn_ecrypt_crypt)(void *, const BYTE *, ULONG, BYTE *, ULONG *);
typedef NTSTATUS_T (WINAPI *fn_ecrypt_finish)(void **);
typedef NTSTATUS_T (WINAPI *fn_ecrypt_hashpw)(const TEST_UNICODE_STRING *, const TEST_UNICODE_STRING *, ULONG, BYTE *);
typedef NTSTATUS_T (WINAPI *fn_ecrypt_randkey)(const BYTE *, ULONG, BYTE *);
typedef NTSTATUS_T (WINAPI *fn_ecrypt_control)(ULONG, void *, BYTE *, ULONG);
typedef NTSTATUS_T (WINAPI *fn_ecrypt_prf)(const BYTE *, ULONG, const BYTE *, ULONG, BYTE *);
typedef NTSTATUS_T (WINAPI *fn_ecrypt_prf_plus)(const BYTE *, ULONG, const BYTE *, ULONG, BYTE *, ULONG);

typedef struct {
    INT32              EncryptionType;
    ULONG              BlockSize;
    INT32              ExportableEncryptionType;
    ULONG              KeySize;
    ULONG              Size;
    INT32              PreferredCheckSum;
    ULONG              Attributes;
    ULONG              Reserved;
    const WCHAR       *Name;
    fn_ecrypt_init     Initialize;
    fn_ecrypt_crypt    Encrypt;
    fn_ecrypt_crypt    Decrypt;
    fn_ecrypt_finish   Finish;
    fn_ecrypt_hashpw   HashPassword;
    fn_ecrypt_randkey  RandomKey;
    fn_ecrypt_control  Control;
    fn_ecrypt_crypt    EncryptPlain;
    fn_ecrypt_crypt    DecryptPlain;
    fn_ecrypt_prf      Prf;
    fn_ecrypt_prf_plus PrfPlus;
} TEST_KERB_ECRYPT;
_Static_assert(sizeof(TEST_KERB_ECRYPT) == 0x80, "KERB_ECRYPT size");

typedef NTSTATUS_T (WINAPI *fn_ck_init)(ULONG, void **);
typedef NTSTATUS_T (WINAPI *fn_ck_sum)(void *, ULONG, const BYTE *);
typedef NTSTATUS_T (WINAPI *fn_ck_finalize)(void *, BYTE *);
typedef NTSTATUS_T (WINAPI *fn_ck_finish)(void **);
typedef NTSTATUS_T (WINAPI *fn_ck_init_ex)(const BYTE *, ULONG, ULONG, void **);
typedef NTSTATUS_T (WINAPI *fn_ck_init_ex2)(const BYTE *, ULONG, const BYTE *, ULONG, void **);

typedef struct {
    INT32          CheckSumType;
    ULONG          CheckSumSize;
    ULONG          Attributes;
    ULONG          Reserved;
    fn_ck_init     Initialize;
    fn_ck_sum      Sum;
    fn_ck_finalize Finalize;
    fn_ck_finish   Finish;
    fn_ck_init_ex  InitializeEx;
    fn_ck_init_ex2 InitializeEx2;
} TEST_KERB_CHECKSUM;
_Static_assert(sizeof(TEST_KERB_CHECKSUM) == 0x40, "KERB_CHECKSUM size");

typedef BOOLEAN (WINAPI *fn_rng_gen)(BYTE *, ULONG);

typedef struct {
    ULONG      Type;
    ULONG      Attributes;
    void      *Initialize;
    fn_rng_gen GenerateRandomBits;
} TEST_KERB_RNG;
_Static_assert(sizeof(TEST_KERB_RNG) == 0x18, "KERB_RNG size");

typedef NTSTATUS_T (WINAPI *fn_CDBuildVect)(ULONG *, INT32 *);
typedef NTSTATUS_T (WINAPI *fn_CDBuildIntegrityVect)(ULONG *, INT32 *);
typedef NTSTATUS_T (WINAPI *fn_CDLocateCSystem)(INT32, const TEST_KERB_ECRYPT **);
typedef NTSTATUS_T (WINAPI *fn_CDFindCommonCSystem)(ULONG, const INT32 *, INT32 *);
typedef NTSTATUS_T (WINAPI *fn_CDFindCommonCSystemWithKey)(ULONG, const INT32 *, ULONG, const INT32 *, INT32 *);
typedef BOOLEAN    (WINAPI *fn_CDGenerateRandomBits)(BYTE *, ULONG);
typedef BOOLEAN    (WINAPI *fn_CDRegisterRng)(const TEST_KERB_RNG *);
typedef BOOLEAN    (WINAPI *fn_CDLocateRng)(ULONG, const TEST_KERB_RNG **);
typedef NTSTATUS_T (WINAPI *fn_CDRegisterCSystem)(const TEST_KERB_ECRYPT *);
typedef NTSTATUS_T (WINAPI *fn_CDRegisterCheckSum)(const TEST_KERB_CHECKSUM *);
typedef NTSTATUS_T (WINAPI *fn_CDLocateCheckSum)(INT32, const TEST_KERB_CHECKSUM **);

static volatile LONG g_custom_rng_calls = 0;

static BOOLEAN WINAPI guest_custom_rng(BYTE *buf, ULONG len) {
    InterlockedIncrement(&g_custom_rng_calls);
    if (len == 0) {
        return 1;
    }
    if (!buf) {
        return 0;
    }
    for (ULONG i = 0; i < len; ++i) {
        buf[i] = (BYTE)(0x60u + (i & 0x3Fu));
    }
    return 1;
}

static NTSTATUS_T WINAPI guest_dummy_ck_init(ULONG flags, void **ctx) {
    (void)flags;
    if (!ctx) {
        return ST_INVALID_PARAMETER;
    }
    *ctx = (void *)(uintptr_t)0x1111u;
    return ST_SUCCESS;
}

static NTSTATUS_T WINAPI guest_dummy_cs_init(const BYTE *key, ULONG klen, ULONG usage, void **ctx) {
    (void)key;
    (void)klen;
    (void)usage;
    if (!ctx) {
        return ST_INVALID_PARAMETER;
    }
    *ctx = (void *)(uintptr_t)0x2222u;
    return ST_SUCCESS;
}

static TEST_UNICODE_STRING make_ustr(const WCHAR *s) {
    size_t n = wcslen(s);
    TEST_UNICODE_STRING u;
    u.Length = (USHORT)(n * sizeof(WCHAR));
    u.MaximumLength = (USHORT)((n + 1) * sizeof(WCHAR));
    u.Pad = 0;
    u.Buffer = s;
    return u;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE cd = LoadLibraryW(L"cryptdll.dll");
    CHECK(k32 != NULL && cd != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(cd));

    GET(cd, fn_CDBuildVect, CDBuildVect);
    GET(cd, fn_CDBuildIntegrityVect, CDBuildIntegrityVect);
    GET(cd, fn_CDLocateCSystem, CDLocateCSystem);
    GET(cd, fn_CDFindCommonCSystem, CDFindCommonCSystem);
    GET(cd, fn_CDFindCommonCSystemWithKey, CDFindCommonCSystemWithKey);
    GET(cd, fn_CDGenerateRandomBits, CDGenerateRandomBits);
    GET(cd, fn_CDRegisterRng, CDRegisterRng);
    GET(cd, fn_CDLocateRng, CDLocateRng);
    GET(cd, fn_CDRegisterCSystem, CDRegisterCSystem);
    GET(cd, fn_CDRegisterCheckSum, CDRegisterCheckSum);
    GET(cd, fn_CDLocateCheckSum, CDLocateCheckSum);

    /* Forwarded MD5 exports remain resolvable. */
    CHECK(GetProcAddress(cd, "MD5Init") != NULL);
    CHECK(GetProcAddress(cd, "MD5Update") != NULL);
    CHECK(GetProcAddress(cd, "MD5Final") != NULL);

    /* 1. CDBuildVect: count query + unaligned fill + NULL count rejection. */
    CHECK(pCDBuildVect(NULL, NULL) == ST_INVALID_PARAMETER);
    ULONG count = 0;
    CHECK(pCDBuildVect(&count, NULL) == ST_SUCCESS);
    CHECK(count == 16u);

    BYTE raw_vect[16 * 4 + 2];
    memset(raw_vect, 0xA5, sizeof(raw_vect));
    ULONG count2 = 0;
    CHECK(pCDBuildVect(&count2, (INT32 *)(void *)(raw_vect + 1)) == ST_SUCCESS);
    CHECK(count2 == 16u);
    CHECK(raw_vect[0] == 0xA5 && raw_vect[sizeof(raw_vect) - 1] == 0xA5);
    INT32 expected_all[16] = {
        18, 17, 23, -133, -128, 3, 1, -140, -141, 24, -135, -134, -136, -132, -149, -148
    };
    INT32 got_all[16];
    memcpy(got_all, raw_vect + 1, sizeof(got_all));
    CHECK(memcmp(got_all, expected_all, sizeof(got_all)) == 0);

    /* 2. CDBuildIntegrityVect: NULL query, too-small preserves count, full fill. */
    ULONG icount = 0;
    CHECK(pCDBuildIntegrityVect(&icount, NULL) == ST_SUCCESS);
    CHECK(icount == 9u);

    ULONG small = 3u;
    INT32 small_buf[3] = { 0, 0, 0 };
    CHECK(pCDBuildIntegrityVect(&small, small_buf) == ST_BUFFER_TOO_SMALL);
    CHECK(small == 3u);

    ULONG full_cap = 12u;
    INT32 got_int[12];
    CHECK(pCDBuildIntegrityVect(&full_cap, got_int) == ST_SUCCESS);
    CHECK(full_cap == 9u);
    INT32 expected_int[9] = { 18, 17, 23, -133, -128, 3, 1, 24, -135 };
    CHECK(memcmp(got_int, expected_int, sizeof(expected_int)) == 0);

    /* 3. CDFindCommonCSystem & CDFindCommonCSystemWithKey (unaligned). */
    INT32 client_list[3] = { 999, 23, 18 };
    BYTE raw_client[sizeof(client_list) + 2];
    memcpy(raw_client + 1, client_list, sizeof(client_list));
    BYTE raw_out[sizeof(INT32) + 2];
    memset(raw_out, 0x5A, sizeof(raw_out));

    CHECK(pCDFindCommonCSystem(3u, (const INT32 *)(const void *)(raw_client + 1),
                               (INT32 *)(void *)(raw_out + 1)) == ST_SUCCESS);
    INT32 common = 0;
    memcpy(&common, raw_out + 1, sizeof(common));
    CHECK(common == 23);
    CHECK(raw_out[0] == 0x5A && raw_out[sizeof(raw_out) - 1] == 0x5A);

    INT32 server_list[2] = { 18, 17 };
    CHECK(pCDFindCommonCSystemWithKey(3u, client_list, 2u, server_list, &common) == ST_SUCCESS);
    CHECK(common == 18);

    INT32 bad_client[2] = { 555, 666 };
    common = 777;
    CHECK(pCDFindCommonCSystem(2u, bad_client, &common) == ST_ETYPE_NOT_SUPPORTED);
    CHECK(common == 0);

    INT32 disjoint[2] = { 1, 3 };
    common = 777;
    CHECK(pCDFindCommonCSystemWithKey(3u, client_list, 2u, disjoint, &common) == ST_ETYPE_NOT_SUPPORTED);
    CHECK(common == 0);

    /* 4. CDLocateCSystem + real AES-128 / AES-256 / RC4-HMAC / DES crypto calls! */
    const TEST_KERB_ECRYPT *sentinel_cs = (const TEST_KERB_ECRYPT *)(uintptr_t)0x12345678ULL;
    const TEST_KERB_ECRYPT *miss_cs = sentinel_cs;
    CHECK(pCDLocateCSystem(9999, &miss_cs) == ST_ETYPE_NOT_SUPPORTED);
    CHECK(miss_cs == sentinel_cs);

    const TEST_KERB_ECRYPT *aes128 = NULL;
    const TEST_KERB_ECRYPT *aes256 = NULL;
    CHECK(pCDLocateCSystem(17, &aes128) == ST_SUCCESS && aes128 != NULL);
    CHECK(pCDLocateCSystem(18, &aes256) == ST_SUCCESS && aes256 != NULL);
    CHECK(aes128->EncryptionType == 17 && aes128->KeySize == 16u && aes128->Size == 28u);
    CHECK(aes256->EncryptionType == 18 && aes256->KeySize == 32u && aes256->Size == 28u);
    CHECK(wcscmp(aes128->Name, L"Kerberos AES128-CTS-HMAC-SHA1-96") == 0);
    CHECK(wcscmp(aes256->Name, L"Kerberos AES256-CTS-HMAC-SHA1-96") == 0);

    TEST_UNICODE_STRING pw = make_ustr(L"password");
    TEST_UNICODE_STRING salt = make_ustr(L"ATHENA.MIT.EDUraeburn");
    BYTE k128[16], k256[32];
    CHECK(aes128->HashPassword(&pw, &salt, 1u, k128) == ST_SUCCESS);
    const BYTE exp_k128[16] = {
        0x42, 0x26, 0x3c, 0x6e, 0x89, 0xf4, 0xfc, 0x28,
        0xb8, 0xdf, 0x68, 0xee, 0x09, 0x79, 0x9f, 0x15
    };
    CHECK(memcmp(k128, exp_k128, 16) == 0);

    CHECK(aes256->HashPassword(&pw, &salt, 1u, k256) == ST_SUCCESS);
    const BYTE exp_k256[32] = {
        0xfe, 0x69, 0x7b, 0x52, 0xbc, 0x0d, 0x3c, 0xe1,
        0x44, 0x32, 0xba, 0x03, 0x6a, 0x92, 0xe6, 0x5b,
        0xbb, 0x52, 0x28, 0x09, 0x90, 0xa2, 0xfa, 0x27,
        0x88, 0x39, 0x98, 0xd7, 0x2a, 0xf3, 0x01, 0x61
    };
    CHECK(memcmp(k256, exp_k256, 32) == 0);

    BYTE prf128[16];
    CHECK(aes128->Prf(k128, 16u, (const BYTE *)"01", 2u, prf128) == ST_SUCCESS);
    const BYTE exp_prf[16] = {
        0x98, 0x41, 0x2b, 0x85, 0x80, 0x5a, 0xb7, 0xff,
        0xf5, 0x83, 0xe4, 0x18, 0xc6, 0x6c, 0xc9, 0x9b
    };
    CHECK(memcmp(prf128, exp_prf, 16) == 0);

    void *actx = NULL;
    CHECK(aes128->Initialize(k128, 16u, 11u, &actx) == ST_SUCCESS && actx != NULL);
    const char *amsg = "AES128-CTS-HMAC-SHA1-96 guest roundtrip!";
    ULONG amsg_len = (ULONG)strlen(amsg);
    BYTE act[128];
    ULONG act_len = sizeof(act);
    CHECK(aes128->Encrypt(actx, (const BYTE *)amsg, amsg_len, act, &act_len) == ST_SUCCESS);
    CHECK(act_len == amsg_len + 28u);

    BYTE apt[128];
    ULONG apt_len = sizeof(apt);
    CHECK(aes128->Decrypt(actx, act, act_len, apt, &apt_len) == ST_SUCCESS);
    CHECK(apt_len == amsg_len && memcmp(apt, amsg, amsg_len) == 0);

    act[act_len - 1] ^= 0x01u;
    apt_len = sizeof(apt);
    CHECK(aes128->Decrypt(actx, act, act_len, apt, &apt_len) == ST_MESSAGE_ALTERED);
    CHECK(aes128->Finish(&actx) == ST_SUCCESS && actx == NULL);

    /* RC4-HMAC (23): RFC 4757 NT hash + Encrypt/Decrypt + tamper detection. */
    const TEST_KERB_ECRYPT *rc4 = NULL;
    CHECK(pCDLocateCSystem(23, &rc4) == ST_SUCCESS && rc4 != NULL);
    BYTE nt_hash[16];
    CHECK(rc4->HashPassword(&pw, NULL, 0u, nt_hash) == ST_SUCCESS);
    const BYTE exp_nt[16] = {
        0x88, 0x46, 0xf7, 0xea, 0xee, 0x8f, 0xb1, 0x17,
        0xad, 0x06, 0xbd, 0xd8, 0x30, 0xb7, 0x58, 0x6c
    };
    CHECK(memcmp(nt_hash, exp_nt, 16) == 0);

    void *rctx = NULL;
    CHECK(rc4->Initialize(nt_hash, 16u, 2u, &rctx) == ST_SUCCESS && rctx != NULL);
    const char *rmsg = "RC4-HMAC guest test";
    ULONG rmsg_len = (ULONG)strlen(rmsg);
    BYTE rct[128];
    ULONG rct_len = sizeof(rct);
    CHECK(rc4->Encrypt(rctx, (const BYTE *)rmsg, rmsg_len, rct, &rct_len) == ST_SUCCESS);
    CHECK(rct_len == rmsg_len + 24u);

    BYTE rpt[128];
    ULONG rpt_len = sizeof(rpt);
    CHECK(rc4->Decrypt(rctx, rct, rct_len, rpt, &rpt_len) == ST_SUCCESS);
    CHECK(rpt_len == rmsg_len && memcmp(rpt, rmsg, rmsg_len) == 0);
    rct[0] ^= 0x40u;
    CHECK(rc4->Decrypt(rctx, rct, rct_len, rpt, &rpt_len) == ST_UNSUCCESSFUL);
    CHECK(rc4->Finish(&rctx) == ST_SUCCESS && rctx == NULL);

    /* DES-CBC-MD5 (3): RandomKey + Encrypt/Decrypt. */
    const TEST_KERB_ECRYPT *des = NULL;
    CHECK(pCDLocateCSystem(3, &des) == ST_SUCCESS && des != NULL);
    BYTE des_key[8];
    CHECK(des->RandomKey(NULL, 0u, des_key) == ST_SUCCESS);
    void *dctx = NULL;
    CHECK(des->Initialize(des_key, 8u, 0u, &dctx) == ST_SUCCESS && dctx != NULL);
    const char *dmsg = "DES-CBC-MD5-TEST";
    BYTE dct[64], dpt[64];
    ULONG dct_len = sizeof(dct), dpt_len = sizeof(dpt);
    CHECK(des->Encrypt(dctx, (const BYTE *)dmsg, 16u, dct, &dct_len) == ST_SUCCESS);
    CHECK(des->Decrypt(dctx, dct, dct_len, dpt, &dpt_len) == ST_SUCCESS);
    CHECK(dpt_len >= 16u && memcmp(dpt, dmsg, 16) == 0);
    CHECK(des->Finish(&dctx) == ST_SUCCESS && dctx == NULL);

    /* 5. CDLocateCheckSum + real checksum invocations. */
    const TEST_KERB_CHECKSUM *sentinel_ck = (const TEST_KERB_CHECKSUM *)(uintptr_t)0x87654321ULL;
    const TEST_KERB_CHECKSUM *miss_ck = sentinel_ck;
    CHECK(pCDLocateCheckSum(9999, &miss_ck) == ST_CKSUM_NOT_SUPPORTED);
    CHECK(miss_ck == sentinel_ck);

    const TEST_KERB_CHECKSUM *ck_crc = NULL;
    const TEST_KERB_CHECKSUM *ck_ieee = NULL;
    const TEST_KERB_CHECKSUM *ck_hmac_md5 = NULL;
    const TEST_KERB_CHECKSUM *ck_aes128 = NULL;
    const TEST_KERB_CHECKSUM *ck_des_mac = NULL;
    CHECK(pCDLocateCheckSum(1, &ck_crc) == ST_SUCCESS && ck_crc->CheckSumSize == 4u);
    CHECK(pCDLocateCheckSum(-132, &ck_ieee) == ST_SUCCESS && ck_ieee->CheckSumSize == 4u);
    CHECK(pCDLocateCheckSum(-138, &ck_hmac_md5) == ST_SUCCESS && ck_hmac_md5->CheckSumSize == 16u);
    CHECK(pCDLocateCheckSum(15, &ck_aes128) == ST_SUCCESS && ck_aes128->CheckSumSize == 12u);
    CHECK(pCDLocateCheckSum(4, &ck_des_mac) == ST_SUCCESS && ck_des_mac->CheckSumSize == 16u);

    void *cctx = NULL;
    UINT32 crc_val = 0;
    CHECK(ck_crc->Initialize(0u, &cctx) == ST_SUCCESS);
    CHECK(ck_crc->Sum(cctx, 9u, (const BYTE *)"123456789") == ST_SUCCESS);
    CHECK(ck_crc->Finalize(cctx, (BYTE *)&crc_val) == ST_SUCCESS);
    CHECK(crc_val == 0x2dfd2d88u);
    CHECK(ck_crc->Finish(&cctx) == ST_SUCCESS && cctx == NULL);

    CHECK(ck_ieee->Initialize(0u, &cctx) == ST_SUCCESS);
    CHECK(ck_ieee->Sum(cctx, 9u, (const BYTE *)"123456789") == ST_SUCCESS);
    CHECK(ck_ieee->Finalize(cctx, (BYTE *)&crc_val) == ST_SUCCESS);
    CHECK(crc_val == 0xcbf43926u);
    CHECK(ck_ieee->Finish(&cctx) == ST_SUCCESS && cctx == NULL);

    const BYTE md5_key[16] = {
        0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77,
        0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff
    };
    const BYTE exp_hmac_md5[16] = {
        0x93, 0x42, 0x1f, 0x7b, 0x79, 0x54, 0xb1, 0xd2,
        0x7c, 0x22, 0xe6, 0xeb, 0x91, 0x08, 0x0f, 0xfc
    };
    BYTE got_hmac_md5[16];
    CHECK(ck_hmac_md5->Initialize(0u, &cctx) == ST_NOT_IMPLEMENTED);
    CHECK(ck_hmac_md5->InitializeEx(md5_key, 16u, 1u, &cctx) == ST_SUCCESS);
    CHECK(ck_hmac_md5->Sum(cctx, 14u, (const BYTE *)"hello kerberos") == ST_SUCCESS);
    CHECK(ck_hmac_md5->Finalize(cctx, got_hmac_md5) == ST_SUCCESS);
    CHECK(memcmp(got_hmac_md5, exp_hmac_md5, 16) == 0);
    CHECK(ck_hmac_md5->Finish(&cctx) == ST_SUCCESS && cctx == NULL);

    const BYTE exp_ck15[12] = {
        0x10, 0x88, 0x2f, 0xc7, 0x12, 0x92, 0x3f, 0x93, 0x48, 0x79, 0xfb, 0x52
    };
    BYTE got_ck15[12];
    CHECK(ck_aes128->InitializeEx(k128, 16u, 1u, &cctx) == ST_SUCCESS);
    CHECK(ck_aes128->Sum(cctx, 14u, (const BYTE *)"hello kerberos") == ST_SUCCESS);
    CHECK(ck_aes128->Finalize(cctx, got_ck15) == ST_SUCCESS);
    CHECK(memcmp(got_ck15, exp_ck15, 12) == 0);
    CHECK(ck_aes128->Finish(&cctx) == ST_SUCCESS && cctx == NULL);

    /* DES-MAC (4) InitializeEx2 sign & verify roundtrip. */
    const BYTE dkey[8] = { 0x13, 0x34, 0x57, 0x79, 0x9B, 0xBC, 0xDF, 0xF1 };
    BYTE dmac1[16], dmac2[16];
    CHECK(ck_des_mac->Initialize(0u, &cctx) == ST_NOT_IMPLEMENTED);
    CHECK(ck_des_mac->InitializeEx(dkey, 8u, 0u, &cctx) == ST_NOT_IMPLEMENTED);
    CHECK(ck_des_mac->InitializeEx2(dkey, 8u, NULL, 0u, &cctx) == ST_SUCCESS);
    CHECK(ck_des_mac->Sum(cctx, 10u, (const BYTE *)"0123456789") == ST_SUCCESS);
    CHECK(ck_des_mac->Finalize(cctx, dmac1) == ST_SUCCESS);
    CHECK(ck_des_mac->Finish(&cctx) == ST_SUCCESS && cctx == NULL);
    CHECK(ck_des_mac->InitializeEx2(dkey, 8u, dmac1, 0u, &cctx) == ST_SUCCESS);
    CHECK(ck_des_mac->Sum(cctx, 10u, (const BYTE *)"0123456789") == ST_SUCCESS);
    CHECK(ck_des_mac->Finalize(cctx, dmac2) == ST_SUCCESS);
    CHECK(ck_des_mac->Finish(&cctx) == ST_SUCCESS && cctx == NULL);
    CHECK(memcmp(dmac1, dmac2, 16) == 0);

    /* 6. CDLocateRng, CDGenerateRandomBits, and CDRegisterRng (guest callback!). */
    const TEST_KERB_RNG *rng = NULL;
    CHECK(pCDLocateRng(1u, &rng) == 1 && rng != NULL);
    CHECK(rng->Type == 1u && rng->Attributes == 1u && rng->GenerateRandomBits != NULL);

    const TEST_KERB_RNG *miss_rng = rng;
    CHECK(pCDLocateRng(99u, &miss_rng) == 0 && miss_rng == NULL);

    BYTE rand_buf[32];
    memset(rand_buf, 0, sizeof(rand_buf));
    CHECK(pCDGenerateRandomBits(rand_buf, 32u) == 1);
    int nonzero = 0;
    for (size_t i = 0; i < sizeof(rand_buf); ++i) {
        if (rand_buf[i] != 0) nonzero = 1;
    }
    CHECK(nonzero);
    CHECK(pCDGenerateRandomBits(NULL, 0u) == 1);
    CHECK(pCDGenerateRandomBits(NULL, 8u) == 0);

    /* Direct invocation of builtin RNG callback pointer from guest code. */
    BYTE rand_buf2[16];
    CHECK(rng->GenerateRandomBits(rand_buf2, 16u) == 1);

    /* Reject non-executable / NULL callbacks in CDRegisterRng. */
    BYTE non_exec_data[16] = { 0 };
    TEST_KERB_RNG bad_rng;
    memset(&bad_rng, 0, sizeof(bad_rng));
    bad_rng.Type = 50u;
    CHECK(pCDRegisterRng(&bad_rng) == 0);
    bad_rng.GenerateRandomBits = (fn_rng_gen)(void *)non_exec_data;
    CHECK(pCDRegisterRng(&bad_rng) == 0);

    /* Register valid guest RNG callback -> CDGenerateRandomBits dispatches to it. */
    TEST_KERB_RNG custom_rng;
    memset(&custom_rng, 0, sizeof(custom_rng));
    custom_rng.Type = 51u;
    custom_rng.Attributes = 7u;
    custom_rng.GenerateRandomBits = guest_custom_rng;
    CHECK(pCDRegisterRng(&custom_rng) == 1);

    const TEST_KERB_RNG *found_rng = NULL;
    CHECK(pCDLocateRng(51u, &found_rng) == 1 && found_rng != NULL);
    CHECK(found_rng->Attributes == 7u);

    BYTE det[8];
    CHECK(pCDGenerateRandomBits(det, 8u) == 1);
    CHECK(g_custom_rng_calls == 1);
    for (ULONG i = 0; i < 8u; ++i) {
        CHECK(det[i] == (BYTE)(0x60u + i));
    }

    /* Capacity limit: 1 builtin + 3 custom = 4 max; 4th registration fails. */
    custom_rng.Type = 52u;
    CHECK(pCDRegisterRng(&custom_rng) == 1);
    custom_rng.Type = 53u;
    CHECK(pCDRegisterRng(&custom_rng) == 1);
    custom_rng.Type = 54u;
    CHECK(pCDRegisterRng(&custom_rng) == 0);

    /* 7. CDRegisterCheckSum & CDRegisterCSystem: validation, LIFO override, capacity. */
    TEST_KERB_CHECKSUM bad_ck;
    memset(&bad_ck, 0, sizeof(bad_ck));
    bad_ck.CheckSumType = 7001;
    bad_ck.Initialize = (fn_ck_init)(void *)non_exec_data;
    CHECK(pCDRegisterCheckSum(&bad_ck) == ST_INVALID_PARAMETER);

    for (int i = 0; i < 8; ++i) {
        TEST_KERB_CHECKSUM custom_ck;
        memset(&custom_ck, 0, sizeof(custom_ck));
        custom_ck.CheckSumType = (i == 0) ? 1 : (7100 + i);
        custom_ck.CheckSumSize = 88u;
        custom_ck.Initialize = guest_dummy_ck_init;
        CHECK(pCDRegisterCheckSum(&custom_ck) == ST_SUCCESS);
    }
    const TEST_KERB_CHECKSUM *over_ck = NULL;
    CHECK(pCDLocateCheckSum(1, &over_ck) == ST_SUCCESS && over_ck->CheckSumSize == 88u);
    void *dummy_ctx = NULL;
    CHECK(over_ck->Initialize(0u, &dummy_ctx) == ST_SUCCESS);
    CHECK(dummy_ctx == (void *)(uintptr_t)0x1111u);

    TEST_KERB_CHECKSUM extra_ck;
    memset(&extra_ck, 0, sizeof(extra_ck));
    extra_ck.CheckSumType = 7200;
    CHECK(pCDRegisterCheckSum(&extra_ck) == ST_INSUFFICIENT_RES);

    TEST_KERB_ECRYPT bad_cs;
    memset(&bad_cs, 0, sizeof(bad_cs));
    bad_cs.EncryptionType = 8001;
    bad_cs.Initialize = (fn_ecrypt_init)(void *)non_exec_data;
    CHECK(pCDRegisterCSystem(&bad_cs) == ST_INVALID_PARAMETER);

    for (int i = 0; i < 7; ++i) {
        TEST_KERB_ECRYPT custom_cs;
        memset(&custom_cs, 0, sizeof(custom_cs));
        custom_cs.EncryptionType = (i == 0) ? 17 : (8100 + i);
        custom_cs.KeySize = 64u;
        custom_cs.Attributes = 0x04u;
        custom_cs.Name = L"Custom Guest EType";
        custom_cs.Initialize = guest_dummy_cs_init;
        CHECK(pCDRegisterCSystem(&custom_cs) == ST_SUCCESS);
    }
    const TEST_KERB_ECRYPT *over_cs = NULL;
    CHECK(pCDLocateCSystem(17, &over_cs) == ST_SUCCESS && over_cs->KeySize == 64u);
    dummy_ctx = NULL;
    CHECK(over_cs->Initialize(NULL, 0u, 0u, &dummy_ctx) == ST_SUCCESS);
    CHECK(dummy_ctx == (void *)(uintptr_t)0x2222u);

    ULONG final_count = 0;
    CHECK(pCDBuildVect(&final_count, NULL) == ST_SUCCESS && final_count == 23u);
    ULONG final_icount = 0;
    CHECK(pCDBuildIntegrityVect(&final_icount, NULL) == ST_SUCCESS && final_icount == 16u);

    TEST_KERB_ECRYPT extra_cs;
    memset(&extra_cs, 0, sizeof(extra_cs));
    extra_cs.EncryptionType = 8200;
    CHECK(pCDRegisterCSystem(&extra_cs) == ST_INSUFFICIENT_RES);

    puts("PASS zero_cryptdll_51");
    return 0;
}
