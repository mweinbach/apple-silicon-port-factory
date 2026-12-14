// Dynamic Win64 guest test for verified guest-local tbs.dll retail exports:
//   Tbsi_ShaHash                     (ord #16, RVA 0xb840)
//   Tbsi_FilterLog                   (ord #8,  RVA 0xb550)
//   Tbsi_Create_Attestation_From_Log (ord #1,  RVA 0xac40)
//
// Cross-checks BCrypt-backed SHA-1/256/384 plain + HMAC vectors, size queries,
// unaligned odd-offset buffers, PAGE_READONLY output rejection, TCG SHA-1 and
// Crypto-Agile (Spec ID Event03) log filtering, SIPA 0xC0010004 trust-point
// extraction, PCR 0..23 replay (StartupLocality, H-CRTM, DRTM 0xFF), and
// withheld hardware/identity stubs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

typedef LONG NTSTATUS;

#define G_STATUS_SUCCESS                 ((NTSTATUS)0x00000000L)
#define G_STATUS_UNSUCCESSFUL            ((NTSTATUS)0xC0000001L)
#define G_STATUS_INVALID_PARAMETER       ((NTSTATUS)0xC000000DL)
#define G_STATUS_BUFFER_TOO_SMALL        ((NTSTATUS)0xC0000023L)
#define G_STATUS_WIN32_INVALID_DATA      ((NTSTATUS)0xC007000DL)
#define G_STATUS_WIN32_INVALID_PARAMETER ((NTSTATUS)0xC0070057L)

#define G_EV_NO_ACTION                   0x00000003u
#define G_EV_EFI_HCRTM_EVENT             0x80000010u
#define G_PCR_NO_ACTION_SIPA             0xFFFFFFFFu

#define G_SIPA_TRUSTPOINT_AGG            0xC0010004u
#define G_SIPA_TAG_QUOTE                 0x80080001u
#define G_SIPA_TAG_SIGNATURE             0x80080002u
#define G_SIPA_TAG_KEY_NAME              0x80080003u
#define G_SIPA_TAG_KEY_HASH              0x80080004u

#define G_PCR_MASK_ATTESTATION           0x0000F77Fu
#define G_PCP_ATTESTATION_MAGIC          0x53444150u // "PADS"
#define G_TPM_ALG_SHA1                   0x0004u
#define G_TPM_ALG_SHA256                 0x000Bu

typedef NTSTATUS (WINAPI *fn_Tbsi_ShaHash)(
    LPCWSTR pszAlgId,
    const BYTE *pbSecret,
    ULONG cbSecret,
    const BYTE *pbInput,
    ULONG cbInput,
    BYTE *pbOutput,
    ULONG cbOutput,
    ULONG *pcbResult
);

typedef NTSTATUS (WINAPI *fn_Tbsi_FilterLog)(
    const BYTE *pbInputLog,
    UINT32 cbInputLog,
    UINT32 pcrMask,
    BYTE *pbOutputLog,
    UINT32 cbOutputLog,
    UINT32 *pcbResult
);

typedef NTSTATUS (WINAPI *fn_Tbsi_Create_Attestation_From_Log)(
    const BYTE *pbInputLog,
    UINT32 cbInputLog,
    LPCWSTR pszKeyName,
    LPCWSTR *ppszKeyName,
    BYTE *pbKeyHash,
    BYTE *pbOutput,
    UINT32 cbOutput,
    UINT32 *pcbResult,
    UINT32 dwFlags
);

typedef struct ByteBuf {
    BYTE data[4096];
    size_t len;
} ByteBuf;

static void buf_reset(ByteBuf *b) {
    b->len = 0;
}

static int buf_push(ByteBuf *b, const void *src, size_t n) {
    if (b->len + n > sizeof(b->data)) return 0;
    if (n > 0) memcpy(b->data + b->len, src, n);
    b->len += n;
    return 1;
}

static int buf_push_u16(ByteBuf *b, uint16_t v) {
    BYTE raw[2];
    raw[0] = (BYTE)(v & 0xFFu);
    raw[1] = (BYTE)((v >> 8) & 0xFFu);
    return buf_push(b, raw, 2);
}

static int buf_push_u32(ByteBuf *b, uint32_t v) {
    BYTE raw[4];
    raw[0] = (BYTE)(v & 0xFFu);
    raw[1] = (BYTE)((v >> 8) & 0xFFu);
    raw[2] = (BYTE)((v >> 16) & 0xFFu);
    raw[3] = (BYTE)((v >> 24) & 0xFFu);
    return buf_push(b, raw, 4);
}

static uint32_t rd_u32(const BYTE *p) {
    return (uint32_t)p[0]
         | ((uint32_t)p[1] << 8)
         | ((uint32_t)p[2] << 16)
         | ((uint32_t)p[3] << 24);
}

static int push_tlv(ByteBuf *b, uint32_t tag, const void *payload, uint32_t len) {
    return buf_push_u32(b, tag) && buf_push_u32(b, len) && buf_push(b, payload, len);
}

static int push_sha1_event(
    ByteBuf *b,
    uint32_t pcr,
    uint32_t ev_type,
    const BYTE digest[20],
    const void *data,
    uint32_t data_len
) {
    return buf_push_u32(b, pcr)
        && buf_push_u32(b, ev_type)
        && buf_push(b, digest, 20)
        && buf_push_u32(b, data_len)
        && buf_push(b, data, data_len);
}

static int push_spec_id_03(ByteBuf *b) {
    ByteBuf hdr;
    buf_reset(&hdr);
    static const char sig[16] = "Spec ID Event03";
    BYTE ver[4] = { 0, 2, 0, 2 }; // minor=0, major=2, errata=0, uintnSize=2
    BYTE vendor_sz = 0;
    if (!buf_push(&hdr, sig, 16)) return 0;
    if (!buf_push_u32(&hdr, 0u)) return 0; // platformClass
    if (!buf_push(&hdr, ver, 4)) return 0;
    if (!buf_push_u32(&hdr, 2u)) return 0; // numberOfAlgorithms = 2
    if (!buf_push_u16(&hdr, G_TPM_ALG_SHA1) || !buf_push_u16(&hdr, 20u)) return 0;
    if (!buf_push_u16(&hdr, G_TPM_ALG_SHA256) || !buf_push_u16(&hdr, 32u)) return 0;
    if (!buf_push(&hdr, &vendor_sz, 1)) return 0;
    BYTE zero20[20];
    memset(zero20, 0, sizeof(zero20));
    return push_sha1_event(b, 0u, G_EV_NO_ACTION, zero20, hdr.data, (uint32_t)hdr.len);
}

static int push_agile_event(
    ByteBuf *b,
    uint32_t pcr,
    uint32_t ev_type,
    const BYTE d1[20],
    const BYTE d256[32],
    const void *data,
    uint32_t data_len
) {
    return buf_push_u32(b, pcr)
        && buf_push_u32(b, ev_type)
        && buf_push_u32(b, 2u)
        && buf_push_u16(b, G_TPM_ALG_SHA1)
        && buf_push(b, d1, 20)
        && buf_push_u16(b, G_TPM_ALG_SHA256)
        && buf_push(b, d256, 32)
        && buf_push_u32(b, data_len)
        && buf_push(b, data, data_len);
}

static int build_trustpoint(
    ByteBuf *out,
    const WCHAR *name,
    const BYTE *hash20,
    const BYTE *quote,
    uint32_t quote_len,
    const BYTE *sig,
    uint32_t sig_len
) {
    buf_reset(out);
    uint32_t name_bytes = (uint32_t)((wcslen(name) + 1) * sizeof(WCHAR));
    if (!push_tlv(out, G_SIPA_TAG_KEY_NAME, name, name_bytes)) return 0;
    if (hash20 && !push_tlv(out, G_SIPA_TAG_KEY_HASH, hash20, 20u)) return 0;
    if (!push_tlv(out, G_SIPA_TAG_QUOTE, quote, quote_len)) return 0;
    if (!push_tlv(out, G_SIPA_TAG_SIGNATURE, sig, sig_len)) return 0;
    return 1;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE tbs = LoadLibraryW(L"tbs.dll");
    CHECK(k32 != NULL && tbs != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(tbs));

    GET(tbs, fn_Tbsi_ShaHash, Tbsi_ShaHash);
    GET(tbs, fn_Tbsi_FilterLog, Tbsi_FilterLog);
    GET(tbs, fn_Tbsi_Create_Attestation_From_Log, Tbsi_Create_Attestation_From_Log);

    CHECK((void *)pTbsi_ShaHash != (void *)pTbsi_FilterLog);
    CHECK((void *)pTbsi_ShaHash != (void *)pTbsi_Create_Attestation_From_Log);
    CHECK((void *)pTbsi_FilterLog != (void *)pTbsi_Create_Attestation_From_Log);

    /* Withheld hardware/driver/identity exports still resolve as distinct thunks (not called). */
    const char *withheld_names[] = {
        "GetDeviceIDWithTimeout",
        "Tbsip_Submit_Command_NonBlocking",
        "Tbsip_TestInterruptInformation",
        "Tbsip_TestMorBit",
    };
    for (size_t i = 0; i < sizeof(withheld_names) / sizeof(withheld_names[0]); i++) {
        FARPROC fp = GetProcAddress(tbs, withheld_names[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pTbsi_ShaHash);
        CHECK((void *)fp != (void *)pTbsi_FilterLog);
        CHECK((void *)fp != (void *)pTbsi_Create_Attestation_From_Log);
    }

    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    CHECK(ro_page != NULL);

    /* ======================================================================
     * 1. Tbsi_ShaHash: sizing, negative checks, plain hashes, HMAC, unaligned
     * ====================================================================== */
    static const BYTE kSha1Abc[20] = {
        0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e,
        0x25, 0x71, 0x78, 0x50, 0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d
    };
    static const BYTE kSha256Abc[32] = {
        0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
        0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad
    };
    static const BYTE kSha384Abc[48] = {
        0xcb, 0x00, 0x75, 0x3f, 0x45, 0xa3, 0x5e, 0x8b, 0xb5, 0xa0, 0x3d, 0x69,
        0x9a, 0xc6, 0x50, 0x07, 0x27, 0x2c, 0x32, 0xab, 0x0e, 0xde, 0xd1, 0x63,
        0x1a, 0x8b, 0x60, 0x5a, 0x43, 0xff, 0x5b, 0xed, 0x80, 0x86, 0x07, 0x2b,
        0xa1, 0xe7, 0xcc, 0x23, 0x58, 0xba, 0xec, 0xa1, 0x34, 0xc8, 0x25, 0xa7
    };
    static const BYTE kSha256Empty[32] = {
        0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f, 0xb9, 0x24,
        0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b, 0x78, 0x52, 0xb8, 0x55
    };
    static const BYTE kHmacSha256Rfc4231[32] = {
        0x5b, 0xdc, 0xc1, 0x46, 0xbf, 0x60, 0x75, 0x4e, 0x6a, 0x04, 0x24, 0x26, 0x08, 0x95, 0x75, 0xc7,
        0x5a, 0x00, 0x3f, 0x08, 0x9d, 0x27, 0x39, 0x83, 0x9d, 0xec, 0x58, 0xb9, 0x64, 0xec, 0x38, 0x43
    };
    static const BYTE kHmacSha1Rfc2202[20] = {
        0xef, 0xfc, 0xdf, 0x6a, 0xe5, 0xeb, 0x2f, 0xa2, 0xd2, 0x74,
        0x16, 0xd5, 0xf1, 0x84, 0xdf, 0x9c, 0x25, 0x9a, 0x7c, 0x79
    };

    ULONG res = 0xDEADBEEFu;
    CHECK(pTbsi_ShaHash(NULL, NULL, 0, NULL, 0, NULL, 0, &res) == G_STATUS_INVALID_PARAMETER);
    CHECK(pTbsi_ShaHash(L"SHA512", NULL, 0, NULL, 0, NULL, 0, &res) == G_STATUS_INVALID_PARAMETER);
    CHECK(pTbsi_ShaHash(L"sha256", NULL, 0, NULL, 0, NULL, 0, &res) == G_STATUS_INVALID_PARAMETER);
    CHECK(pTbsi_ShaHash(L"SHA256", NULL, 0, NULL, 0, NULL, 0, NULL) == G_STATUS_INVALID_PARAMETER);
    CHECK(pTbsi_ShaHash(L"SHA256", NULL, 0, NULL, 0, NULL, 0, (ULONG *)(uintptr_t)0x1234) == G_STATUS_INVALID_PARAMETER);
    CHECK(pTbsi_ShaHash(L"SHA256", NULL, 0, NULL, 0, NULL, 0, (ULONG *)(void *)ro_page) == G_STATUS_INVALID_PARAMETER);
    CHECK(pTbsi_ShaHash(L"SHA256", NULL, 0, (const BYTE *)"abc", 3, ro_page, 32, &res) == G_STATUS_INVALID_PARAMETER);

    /* Unaligned odd-offset alg_id and result_len size queries. */
    BYTE raw_alg[24];
    BYTE raw_len[8];
    memset(raw_alg, 0xAA, sizeof(raw_alg));
    memset(raw_len, 0x5A, sizeof(raw_len));
    memcpy(raw_alg + 1, L"SHA256", sizeof(L"SHA256"));
    CHECK(pTbsi_ShaHash((LPCWSTR)(const void *)(raw_alg + 1), NULL, 0, NULL, 0, NULL, 0, (ULONG *)(void *)(raw_len + 1)) == G_STATUS_SUCCESS);
    ULONG queried = 0;
    memcpy(&queried, raw_len + 1, sizeof(queried));
    CHECK(queried == 32u);
    CHECK(raw_len[0] == 0x5A && raw_len[5] == 0x5A);

    CHECK(pTbsi_ShaHash(L"SHA1", NULL, 0, NULL, 0, NULL, 0, &res) == G_STATUS_SUCCESS && res == 20u);
    CHECK(pTbsi_ShaHash(L"SHA384", NULL, 0, NULL, 0, NULL, 0, &res) == G_STATUS_SUCCESS && res == 48u);

    /* Buffer too small + oversized output length. */
    BYTE small_hash[16];
    memset(small_hash, 0xCC, sizeof(small_hash));
    CHECK(pTbsi_ShaHash(L"SHA256", NULL, 0, (const BYTE *)"abc", 3, small_hash, 16, &res) == G_STATUS_BUFFER_TOO_SMALL);
    CHECK(res == 32u);
    for (size_t i = 0; i < sizeof(small_hash); i++) CHECK(small_hash[i] == 0xCC);

    BYTE big_hash[64];
    memset(big_hash, 0xDD, sizeof(big_hash));
    CHECK(pTbsi_ShaHash(L"SHA256", NULL, 0, (const BYTE *)"abc", 3, big_hash, 64, &res) == G_STATUS_INVALID_PARAMETER);
    for (size_t i = 0; i < sizeof(big_hash); i++) CHECK(big_hash[i] == 0xDD);

    /* Plain SHA-1, SHA-256, SHA-256(""), SHA-384. */
    BYTE h1[20], h256[32], h384[48];
    CHECK(pTbsi_ShaHash(L"SHA1", NULL, 0, (const BYTE *)"abc", 3, h1, 20, &res) == G_STATUS_SUCCESS && res == 20u);
    CHECK(memcmp(h1, kSha1Abc, 20) == 0);
    CHECK(pTbsi_ShaHash(L"SHA256", NULL, 0, (const BYTE *)"abc", 3, h256, 32, &res) == G_STATUS_SUCCESS && res == 32u);
    CHECK(memcmp(h256, kSha256Abc, 32) == 0);
    CHECK(pTbsi_ShaHash(L"SHA256", NULL, 0, NULL, 0, h256, 32, &res) == G_STATUS_SUCCESS && res == 32u);
    CHECK(memcmp(h256, kSha256Empty, 32) == 0);
    CHECK(pTbsi_ShaHash(L"SHA384", NULL, 0, (const BYTE *)"abc", 3, h384, 48, &res) == G_STATUS_SUCCESS && res == 48u);
    CHECK(memcmp(h384, kSha384Abc, 48) == 0);

    /* Odd-offset HMAC-SHA256 and HMAC-SHA1. */
    static const char kHmacMsg[] = "what do ya want for nothing?";
    BYTE raw_hmac[36];
    memset(raw_hmac, 0xA5, sizeof(raw_hmac));
    CHECK(pTbsi_ShaHash(
        L"SHA256",
        (const BYTE *)"Jefe", 4,
        (const BYTE *)kHmacMsg, (ULONG)(sizeof(kHmacMsg) - 1),
        raw_hmac + 1, 32,
        (ULONG *)(void *)(raw_len + 1)) == G_STATUS_SUCCESS);
    memcpy(&queried, raw_len + 1, sizeof(queried));
    CHECK(queried == 32u);
    CHECK(memcmp(raw_hmac + 1, kHmacSha256Rfc4231, 32) == 0);
    CHECK(raw_hmac[0] == 0xA5 && raw_hmac[33] == 0xA5);

    CHECK(pTbsi_ShaHash(
        L"SHA1",
        (const BYTE *)"Jefe", 4,
        (const BYTE *)kHmacMsg, (ULONG)(sizeof(kHmacMsg) - 1),
        h1, 20, &res) == G_STATUS_SUCCESS && res == 20u);
    CHECK(memcmp(h1, kHmacSha1Rfc2202, 20) == 0);

    /* ======================================================================
     * 2. Tbsi_FilterLog: SHA-1, Crypto-Agile, sizing, overlap, read-only dst
     * ====================================================================== */
    UINT32 flen = 99u;
    BYTE tiny[16];
    memset(tiny, 0, sizeof(tiny));
    CHECK(pTbsi_FilterLog(NULL, 32, 1u, NULL, 0, &flen) == G_STATUS_INVALID_PARAMETER);
    CHECK(pTbsi_FilterLog(tiny, 16, 0u, NULL, 0, &flen) == G_STATUS_INVALID_PARAMETER);
    CHECK(pTbsi_FilterLog(tiny, 16, 1u, NULL, 0, NULL) == G_STATUS_INVALID_PARAMETER);
    CHECK(pTbsi_FilterLog(tiny, 16, 1u, NULL, 0, &flen) == G_STATUS_WIN32_INVALID_PARAMETER);
    CHECK(flen == 0u);

    ByteBuf sha1_log;
    buf_reset(&sha1_log);
    BYTE d0[20], d7[20], d12[20], z20[20];
    memset(d0, 0x11, 20);
    memset(d7, 0x77, 20);
    memset(d12, 0x22, 20);
    memset(z20, 0x00, 20);

    size_t s0 = sha1_log.len;
    CHECK(push_sha1_event(&sha1_log, 0u, 1u, d0, "pcr0", 4u));
    size_t e0 = sha1_log.len;
    CHECK(push_sha1_event(&sha1_log, 7u, 1u, d7, "pcr7", 4u));
    size_t s12 = sha1_log.len;
    CHECK(push_sha1_event(&sha1_log, 12u, 2u, d12, "pcr12!", 6u));
    size_t e12 = sha1_log.len;
    CHECK(push_sha1_event(&sha1_log, G_PCR_NO_ACTION_SIPA, G_EV_NO_ACTION, z20, "meta", 4u));

    ByteBuf exp_filt;
    buf_reset(&exp_filt);
    CHECK(buf_push(&exp_filt, sha1_log.data + s0, e0 - s0));
    CHECK(buf_push(&exp_filt, sha1_log.data + s12, e12 - s12));

    UINT32 mask012 = (1u << 0) | (1u << 12);
    CHECK(pTbsi_FilterLog(sha1_log.data, (UINT32)sha1_log.len, mask012, NULL, 0, &flen) == G_STATUS_SUCCESS);
    CHECK(flen == (UINT32)exp_filt.len);

    /* Read-only destination rejected. */
    CHECK(pTbsi_FilterLog(sha1_log.data, (UINT32)sha1_log.len, mask012, ro_page, flen, &flen) == G_STATUS_INVALID_PARAMETER);

    /* Buffer too small preserves sentinel bytes. */
    BYTE short_filt[256];
    memset(short_filt, 0xEE, sizeof(short_filt));
    CHECK(pTbsi_FilterLog(sha1_log.data, (UINT32)sha1_log.len, mask012, short_filt, (UINT32)exp_filt.len - 1u, &flen) == G_STATUS_BUFFER_TOO_SMALL);
    CHECK(flen == (UINT32)exp_filt.len);
    for (size_t i = 0; i < sizeof(short_filt); i++) CHECK(short_filt[i] == 0xEE);

    /* Odd-offset fill + in-place overlap. */
    BYTE raw_filt[256];
    memset(raw_filt, 0x5A, sizeof(raw_filt));
    CHECK(pTbsi_FilterLog(sha1_log.data, (UINT32)sha1_log.len, mask012, raw_filt + 1, (UINT32)exp_filt.len, &flen) == G_STATUS_SUCCESS);
    CHECK(flen == (UINT32)exp_filt.len);
    CHECK(memcmp(raw_filt + 1, exp_filt.data, exp_filt.len) == 0);
    CHECK(raw_filt[0] == 0x5A && raw_filt[1 + exp_filt.len] == 0x5A);

    ByteBuf inplace_log = sha1_log;
    CHECK(pTbsi_FilterLog(inplace_log.data, (UINT32)inplace_log.len, mask012, inplace_log.data, (UINT32)inplace_log.len, &flen) == G_STATUS_SUCCESS);
    CHECK(flen == (UINT32)exp_filt.len);
    CHECK(memcmp(inplace_log.data, exp_filt.data, exp_filt.len) == 0);

    /* Crypto-Agile (Spec ID Event03) log filtering skips Spec ID header. */
    ByteBuf agile_log;
    buf_reset(&agile_log);
    CHECK(push_spec_id_03(&agile_log));
    /* Spec-ID-only log must fail with WIN32_INVALID_DATA. */
    CHECK(pTbsi_FilterLog(agile_log.data, (UINT32)agile_log.len, 1u, NULL, 0, &flen) == G_STATUS_WIN32_INVALID_DATA);

    BYTE d256_a[32], d256_b[32];
    memset(d256_a, 0x20, 32);
    memset(d256_b, 0x40, 32);
    size_t ag0_s = agile_log.len;
    CHECK(push_agile_event(&agile_log, 0u, 1u, d0, d256_a, "ag0", 3u));
    size_t ag0_e = agile_log.len;
    CHECK(push_agile_event(&agile_log, 7u, 1u, d7, d256_b, "ag7", 3u));

    BYTE agile_out[512];
    CHECK(pTbsi_FilterLog(agile_log.data, (UINT32)agile_log.len, 1u << 0, agile_out, sizeof(agile_out), &flen) == G_STATUS_SUCCESS);
    CHECK(flen == (UINT32)(ag0_e - ag0_s));
    CHECK(memcmp(agile_out, agile_log.data + ag0_s, ag0_e - ag0_s) == 0);

    /* ======================================================================
     * 3. Tbsi_Create_Attestation_From_Log: TPM 1.2 SHA-1 & TPM 2.0 Agile
     * ====================================================================== */
    ByteBuf att_log;
    buf_reset(&att_log);
    BYTE loc3[17];
    memcpy(loc3, "StartupLocality", 16);
    loc3[16] = 3;
    CHECK(push_sha1_event(&att_log, 0u, G_EV_NO_ACTION, z20, loc3, 17u));
    CHECK(push_sha1_event(&att_log, 0u, 1u, d0, "ev0", 3u));
    CHECK(push_sha1_event(&att_log, 7u, 1u, d7, "ev7-excluded", 12u));
    CHECK(push_sha1_event(&att_log, 12u, 0x80000001u, d12, "ev12", 4u));

    static const BYTE kQuote1[] = { 0x00, 0x36, 'Q', 'U', 'T', '2', 'A', 'B', 'C', 'D' };
    static const BYTE kSig1[]   = { 'S', 'I', 'G', '1', '!' };
    static const BYTE kQuote2[] = { 0x00, 0x36, 'Q', 'U', 'T', '2', '2', '2', '2', '2', 'X', 'Y' };
    static const BYTE kSig2[]   = { 'S', 'I', 'G', '2', '-', 'O', 'K' };
    BYTE kh1[20], kh2[20];
    memset(kh1, 0xA1, 20);
    memset(kh2, 0xB2, 20);

    ByteBuf tp1, tp2, agg_inner, sipa_ev;
    CHECK(build_trustpoint(&tp1, L"FirstKey", kh1, kQuote1, (uint32_t)sizeof(kQuote1), kSig1, (uint32_t)sizeof(kSig1)));
    CHECK(build_trustpoint(&tp2, L"SecondKey", kh2, kQuote2, (uint32_t)sizeof(kQuote2), kSig2, (uint32_t)sizeof(kSig2)));
    buf_reset(&agg_inner);
    CHECK(push_tlv(&agg_inner, G_SIPA_TRUSTPOINT_AGG, tp1.data, (uint32_t)tp1.len));
    CHECK(push_tlv(&agg_inner, G_SIPA_TRUSTPOINT_AGG, tp2.data, (uint32_t)tp2.len));
    buf_reset(&sipa_ev);
    CHECK(push_tlv(&sipa_ev, G_SIPA_TRUSTPOINT_AGG, agg_inner.data, (uint32_t)agg_inner.len));
    CHECK(push_sha1_event(&att_log, G_PCR_NO_ACTION_SIPA, G_EV_NO_ACTION, z20, sipa_ev.data, (uint32_t)sipa_ev.len));

    /* Negative: invalid flags, missing key, read-only output. */
    UINT32 blob_len = 0;
    CHECK(pTbsi_Create_Attestation_From_Log(att_log.data, (UINT32)att_log.len, NULL, NULL, NULL, NULL, 0, &blob_len, 2u) == G_STATUS_INVALID_PARAMETER);
    CHECK(pTbsi_Create_Attestation_From_Log(att_log.data, (UINT32)att_log.len, L"NoSuchKey", NULL, NULL, NULL, 0, &blob_len, 0u) == G_STATUS_INVALID_PARAMETER);

    /* Size query for "SecondKey" with flags=1. */
    CHECK(pTbsi_Create_Attestation_From_Log(att_log.data, (UINT32)att_log.len, L"SecondKey", NULL, NULL, NULL, 0, &blob_len, 1u) == G_STATUS_SUCCESS);
    CHECK(blob_len > 0x1Cu + 480u + sizeof(kQuote2) + sizeof(kSig2));
    CHECK(blob_len < 2048u);

    CHECK(pTbsi_Create_Attestation_From_Log(att_log.data, (UINT32)att_log.len, L"SecondKey", NULL, NULL, ro_page, blob_len, &blob_len, 0u) == G_STATUS_INVALID_PARAMETER);

    /* Buffer too small reports needed size. */
    UINT32 small_res = 0;
    BYTE tiny_blob[32];
    memset(tiny_blob, 0xCC, sizeof(tiny_blob));
    CHECK(pTbsi_Create_Attestation_From_Log(att_log.data, (UINT32)att_log.len, L"SecondKey", NULL, NULL, tiny_blob, sizeof(tiny_blob), &small_res, 0u) == G_STATUS_BUFFER_TOO_SMALL);
    CHECK(small_res == blob_len);
    for (size_t i = 0; i < sizeof(tiny_blob); i++) CHECK(tiny_blob[i] == 0xCC);

    /* Full fill into odd-offset buffers with sentinel bytes. */
    BYTE raw_blob[2048];
    BYTE raw_kn[sizeof(LPCWSTR) + 4];
    BYTE raw_kh[24];
    memset(raw_blob, 0x5A, sizeof(raw_blob));
    memset(raw_kn, 0xA5, sizeof(raw_kn));
    memset(raw_kh, 0xCC, sizeof(raw_kh));

    UINT32 written_blob = 0;
    CHECK(pTbsi_Create_Attestation_From_Log(
        att_log.data, (UINT32)att_log.len,
        L"SecondKey",
        (LPCWSTR *)(void *)(raw_kn + 1),
        raw_kh + 1,
        raw_blob + 1, blob_len,
        &written_blob,
        0u) == G_STATUS_SUCCESS);
    CHECK(written_blob == blob_len);
    CHECK(raw_blob[0] == 0x5A && raw_blob[1 + blob_len] == 0x5A);
    CHECK(raw_kh[0] == 0xCC && raw_kh[21] == 0xCC);
    CHECK(memcmp(raw_kh + 1, kh2, 20) == 0);
    CHECK(raw_kn[0] == 0xA5 && raw_kn[1 + sizeof(LPCWSTR)] == 0xA5);

    LPCWSTR returned_kn = NULL;
    memcpy(&returned_kn, raw_kn + 1, sizeof(returned_kn));
    CHECK((const BYTE *)returned_kn >= att_log.data && (const BYTE *)returned_kn < att_log.data + att_log.len);
    CHECK(wcscmp(returned_kn, L"SecondKey") == 0);

    const BYTE *blob = raw_blob + 1;
    CHECK(rd_u32(blob + 0)  == G_PCP_ATTESTATION_MAGIC);
    CHECK(rd_u32(blob + 4)  == 1u);     // TPM 1.2
    CHECK(rd_u32(blob + 8)  == 0x1Cu);  // HeaderSize
    CHECK(rd_u32(blob + 12) == 480u);   // 24 * 20
    CHECK(rd_u32(blob + 16) == (UINT32)sizeof(kQuote2));
    CHECK(rd_u32(blob + 20) == (UINT32)sizeof(kSig2));
    UINT32 cb_log = rd_u32(blob + 24);
    CHECK(0x1Cu + 480u + (UINT32)sizeof(kQuote2) + (UINT32)sizeof(kSig2) + cb_log == blob_len);

    /* Cross-check replayed SHA-1 PCRs using Tbsi_ShaHash. */
    const BYTE *pcrs = blob + 0x1C;
    BYTE c0[40], exp_pcr0[20], c12[40], exp_pcr12[20];
    memset(c0, 0, sizeof(c0));
    c0[19] = 3; // StartupLocality 3
    memcpy(c0 + 20, d0, 20);
    CHECK(pTbsi_ShaHash(L"SHA1", NULL, 0, c0, 40, exp_pcr0, 20, &res) == G_STATUS_SUCCESS);
    CHECK(memcmp(pcrs + 0 * 20, exp_pcr0, 20) == 0);
    CHECK(memcmp(pcrs + 7 * 20, z20, 20) == 0); // PCR 7 excluded by 0xF77F

    memset(c12, 0, sizeof(c12));
    memcpy(c12 + 20, d12, 20);
    CHECK(pTbsi_ShaHash(L"SHA1", NULL, 0, c12, 40, exp_pcr12, 20, &res) == G_STATUS_SUCCESS);
    CHECK(memcmp(pcrs + 12 * 20, exp_pcr12, 20) == 0);
    for (size_t i = 17 * 20; i < 23 * 20; i++) CHECK(pcrs[i] == 0xFF);
    CHECK(memcmp(pcrs + 23 * 20, z20, 20) == 0);

    /* Cross-check quote, signature, and filtered log bytes inside the blob. */
    size_t q_off = 0x1Cu + 480u;
    size_t s_off = q_off + sizeof(kQuote2);
    size_t l_off = s_off + sizeof(kSig2);
    CHECK(memcmp(blob + q_off, kQuote2, sizeof(kQuote2)) == 0);
    CHECK(memcmp(blob + s_off, kSig2, sizeof(kSig2)) == 0);

    BYTE check_filt[1024];
    UINT32 check_flen = 0;
    CHECK(pTbsi_FilterLog(att_log.data, (UINT32)att_log.len, G_PCR_MASK_ATTESTATION, check_filt, sizeof(check_filt), &check_flen) == G_STATUS_SUCCESS);
    CHECK(check_flen == cb_log);
    CHECK(memcmp(blob + l_off, check_filt, cb_log) == 0);

    /* TPM 2.0 Crypto-Agile SHA-256 log with H-CRTM (locality 4) -> BLOB2. */
    ByteBuf agile_att;
    buf_reset(&agile_att);
    CHECK(push_spec_id_03(&agile_att));
    BYTE d256_h[32], z32[32];
    memset(d256_h, 0x44, 32);
    memset(z32, 0, 32);
    CHECK(push_agile_event(&agile_att, 0u, G_EV_EFI_HCRTM_EVENT, d0, d256_h, "hcrtm", 5u));

    static const BYTE kQuote20[] = { 0xFF, 'T', 'C', 'G', 0x80, 0x18, 0x01, 0x02 };
    static const BYTE kSig20[]   = { '2', '0', 'S', 'I', 'G' };
    ByteBuf tp20, sipa20;
    CHECK(build_trustpoint(&tp20, L"Tpm2Key", NULL, kQuote20, (uint32_t)sizeof(kQuote20), kSig20, (uint32_t)sizeof(kSig20)));
    buf_reset(&sipa20);
    CHECK(push_tlv(&sipa20, G_SIPA_TRUSTPOINT_AGG, tp20.data, (uint32_t)tp20.len));
    CHECK(push_agile_event(&agile_att, G_PCR_NO_ACTION_SIPA, G_EV_NO_ACTION, z20, z32, sipa20.data, (uint32_t)sipa20.len));

    UINT32 blob2_len = 0;
    CHECK(pTbsi_Create_Attestation_From_Log(agile_att.data, (UINT32)agile_att.len, NULL, NULL, NULL, NULL, 0, &blob2_len, 0u) == G_STATUS_SUCCESS);
    CHECK(blob2_len > 0x20u + 768u && blob2_len < 2048u);

    BYTE blob2[2048];
    UINT32 blob2_written = 0;
    CHECK(pTbsi_Create_Attestation_From_Log(agile_att.data, (UINT32)agile_att.len, NULL, NULL, NULL, blob2, blob2_len, &blob2_written, 0u) == G_STATUS_SUCCESS);
    CHECK(blob2_written == blob2_len);
    CHECK(rd_u32(blob2 + 0)  == G_PCP_ATTESTATION_MAGIC);
    CHECK(rd_u32(blob2 + 4)  == 2u);     // TPM 2.0
    CHECK(rd_u32(blob2 + 8)  == 0x20u);  // BLOB2 HeaderSize
    CHECK(rd_u32(blob2 + 12) == 768u);   // 24 * 32
    CHECK(rd_u32(blob2 + 28) == G_TPM_ALG_SHA256);

    BYTE ch[64], exp_pcr0_256[32];
    memset(ch, 0, sizeof(ch));
    ch[31] = 4; // H-CRTM startup locality 4
    memcpy(ch + 32, d256_h, 32);
    CHECK(pTbsi_ShaHash(L"SHA256", NULL, 0, ch, 64, exp_pcr0_256, 32, &res) == G_STATUS_SUCCESS);
    CHECK(memcmp(blob2 + 0x20, exp_pcr0_256, 32) == 0);
    for (size_t i = 17 * 32; i < 23 * 32; i++) CHECK(blob2[0x20 + i] == 0xFF);
    CHECK(memcmp(blob2 + 0x20 + 23 * 32, z32, 32) == 0);

    /* Invalid StartupLocality (2) must fail PCR replay with STATUS_UNSUCCESSFUL. */
    ByteBuf bad_loc_log;
    buf_reset(&bad_loc_log);
    BYTE bad_loc[17];
    memcpy(bad_loc, "StartupLocality", 16);
    bad_loc[16] = 2;
    CHECK(push_sha1_event(&bad_loc_log, 0u, G_EV_NO_ACTION, z20, bad_loc, 17u));
    CHECK(push_sha1_event(&bad_loc_log, G_PCR_NO_ACTION_SIPA, G_EV_NO_ACTION, z20, sipa_ev.data, (uint32_t)sipa_ev.len));
    UINT32 bad_len = 0;
    CHECK(pTbsi_Create_Attestation_From_Log(bad_loc_log.data, (UINT32)bad_loc_log.len, NULL, NULL, NULL, NULL, 0, &bad_len, 0u) == G_STATUS_SUCCESS);
    CHECK(bad_len < sizeof(blob2));
    CHECK(pTbsi_Create_Attestation_From_Log(bad_loc_log.data, (UINT32)bad_loc_log.len, NULL, NULL, NULL, blob2, bad_len, &bad_len, 0u) == G_STATUS_UNSUCCESSFUL);

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(FreeLibrary(tbs));
    puts("PASS zero_tbs_retail");
    return 0;
}
