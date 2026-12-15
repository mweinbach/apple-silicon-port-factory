// Dynamic Win64 guest regression for mscorwks.dll!CertCreateAuthenticodeLicense.
// Uses existing synthetic TBS cert fixture (cryptnet.rs CERT_WITH_CRL_DIST_POINT
// wrapped as X.509, single Subject CN=Juan Lang; no private key, real license,
// credential, signing, or verification).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <wincrypt.h>

#define PAGE_STRIDE          0x4000u
#define HR_CRYPT_E_NOT_FOUND ((HRESULT)0x80092004u)

typedef struct {
    DWORD          cbSize;
    DWORD          dwFlags;
    DWORD          dwChoice;
    DWORD          padding;
    PCCERT_CONTEXT pCertContext;
    const void    *pReserved18;
    const void    *pReserved20;
    LPCWSTR        pwszDescription;
    LPCWSTR        pwszDescriptionUrl;
} AXL_LICENSE_SIGNER;

_Static_assert(sizeof(AXL_LICENSE_SIGNER) == 0x38, "AXL_LICENSE_SIGNER size");
_Static_assert(offsetof(AXL_LICENSE_SIGNER, cbSize) == 0x00, "cbSize offset");
_Static_assert(offsetof(AXL_LICENSE_SIGNER, dwChoice) == 0x08, "dwChoice offset");
_Static_assert(offsetof(AXL_LICENSE_SIGNER, pCertContext) == 0x10, "pCertContext offset");
_Static_assert(offsetof(AXL_LICENSE_SIGNER, pwszDescription) == 0x28, "pwszDescription offset");
_Static_assert(offsetof(AXL_LICENSE_SIGNER, pwszDescriptionUrl) == 0x30, "pwszDescriptionUrl offset");
_Static_assert(sizeof(CRYPT_DATA_BLOB) == 16, "CRYPT_DATA_BLOB size");
_Static_assert(offsetof(CRYPT_DATA_BLOB, pbData) == 8, "CRYPT_DATA_BLOB.pbData offset");

typedef HRESULT (WINAPI *fn_CertCreateAuthenticodeLicense)(
    const void *signer,
    LPCWSTR manifest,
    const CRYPT_DATA_BLOB *hash,
    DWORD flags,
    LPWSTR *out
);

/* Synthetic TBS certificate from crates/win32-rt/src/misc/cryptnet.rs
 * (CERT_WITH_CRL_DIST_POINT): single Subject CN PrintableString "Juan Lang"
 * (9 bytes, no embedded NUL). */
static const BYTE G_TEST_TBS_CERT[] = {
    0x30, 0x81, 0x9b, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x01, 0x01, 0x30, 0x0d, 0x06, 0x09,
    0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05, 0x05, 0x00, 0x30, 0x14, 0x31, 0x12,
    0x30, 0x10, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x09, 0x4a, 0x75, 0x61, 0x6e, 0x20, 0x4c,
    0x61, 0x6e, 0x67, 0x30, 0x22, 0x18, 0x0f, 0x31, 0x36, 0x30, 0x31, 0x30, 0x31, 0x30, 0x31,
    0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x18, 0x0f, 0x31, 0x36, 0x30, 0x31, 0x30, 0x31,
    0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x30, 0x14, 0x31, 0x12, 0x30, 0x10,
    0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x09, 0x4a, 0x75, 0x61, 0x6e, 0x20, 0x4c, 0x61, 0x6e,
    0x67, 0x30, 0x07, 0x30, 0x02, 0x06, 0x00, 0x03, 0x01, 0x00, 0xa3, 0x29, 0x30, 0x27, 0x30,
    0x25, 0x06, 0x03, 0x55, 0x1d, 0x1f, 0x01, 0x01, 0xff, 0x04, 0x1b, 0x30, 0x19, 0x30, 0x17,
    0xa0, 0x15, 0xa0, 0x13, 0x86, 0x11, 0x68, 0x74, 0x74, 0x70, 0x3a, 0x2f, 0x2f, 0x77, 0x69,
    0x6e, 0x65, 0x68, 0x71, 0x2e, 0x6f, 0x72, 0x67,
};

static DWORD wrap_tbs_as_x509_cert(BYTE *out, DWORD cap) {
    static const BYTE sig_alg[] = {
        0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05, 0x05, 0x00
    };
    static const BYTE sig_val[] = { 0x03, 0x05, 0x00, 0x01, 0x02, 0x03, 0x04 };
    DWORD body = (DWORD)(sizeof(G_TEST_TBS_CERT) + sizeof(sig_alg) + sizeof(sig_val));
    if (body > 0xffu || body + 3u > cap) {
        return 0u;
    }
    out[0] = 0x30;
    out[1] = 0x81;
    out[2] = (BYTE)body;
    DWORD pos = 3u;
    memcpy(out + pos, G_TEST_TBS_CERT, sizeof(G_TEST_TBS_CERT));
    pos += (DWORD)sizeof(G_TEST_TBS_CERT);
    memcpy(out + pos, sig_alg, sizeof(sig_alg));
    pos += (DWORD)sizeof(sig_alg);
    memcpy(out + pos, sig_val, sizeof(sig_val));
    pos += (DWORD)sizeof(sig_val);
    return pos;
}

static int verify_license_out(HANDLE heap, LPWSTR out, LPCWSTR expected) {
    if (!out) {
        fprintf(stderr, "FAIL: license output pointer is NULL\n");
        return 0;
    }
    SIZE_T expected_bytes = (SIZE_T)(wcslen(expected) * sizeof(WCHAR));
    SIZE_T actual_bytes = HeapSize(heap, 0u, out);
    if (actual_bytes == (SIZE_T)-1 || actual_bytes != expected_bytes) {
        fprintf(stderr, "FAIL: HeapSize=%zu expected=%zu\n",
                (size_t)actual_bytes, (size_t)expected_bytes);
        if (actual_bytes != (SIZE_T)-1) {
            HeapFree(heap, 0u, out);
        }
        return 0;
    }
    int ok = (memcmp(out, expected, (size_t)expected_bytes) == 0);
    if (!ok) {
        fprintf(stderr, "FAIL: license UTF-16 bytes differ (len=%zu)\n", (size_t)expected_bytes);
    }
    if (!HeapFree(heap, 0u, out)) {
        fprintf(stderr, "FAIL: HeapFree failed (%lu)\n", GetLastError());
        return 0;
    }
    return ok;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE c32 = GetModuleHandleW(L"crypt32.dll");
    HMODULE mscorwks = LoadLibraryW(L"mscorwks.dll");
    CHECK(k32 != NULL && c32 != NULL && mscorwks != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(c32) && is_port_builtin(mscorwks));

    fn_CertCreateAuthenticodeLicense pCreateLicense =
        (fn_CertCreateAuthenticodeLicense)(void *)GetProcAddress(
            mscorwks, "CertCreateAuthenticodeLicense"
        );
    CHECK(pCreateLicense != NULL);

    HANDLE heap = GetProcessHeap();
    CHECK(heap != NULL);

    BYTE cert_der[256];
    DWORD cert_der_len = wrap_tbs_as_x509_cert(cert_der, (DWORD)sizeof(cert_der));
    CHECK(cert_der_len == 183u);
    PCCERT_CONTEXT cert = CertCreateCertificateContext(X509_ASN_ENCODING, cert_der, cert_der_len);
    CHECK(cert != NULL && cert->pCertInfo != NULL);

    WCHAR subject_buf[64];
    DWORD subject_cch = CertNameToStrW(
        X509_ASN_ENCODING, &cert->pCertInfo->Subject, CERT_X500_NAME_STR, subject_buf, 64u
    );
    CHECK(subject_cch == 13u && wcscmp(subject_buf, L"CN=Juan Lang") == 0);

    static const WCHAR kManifest[] = L"<assemblyIdentity name=\"Example\"/>";
    static const WCHAR kDesc[]     = L"Sample";
    static const WCHAR kUrl[]      = L"https://example.invalid";
    static const WCHAR kEmpty[]    = L"";

    static const WCHAR kExpectedFull[] =
        L"<r:license xmlns:r=\"urn:mpeg:mpeg21:2003:01-REL-R-NS\" "
        L"xmlns:as=\"http://schemas.microsoft.com/windows/pki/2005/Authenticode\">"
        L"<r:grant><as:ManifestInformation Hash=\"01abf0\" Description=\"Sample\" "
        L"Url=\"https://example.invalid\">"
        L"<as:assemblyIdentity name=\"Example\"></as:assemblyIdentity>"
        L"</as:ManifestInformation><as:SignedBy></as:SignedBy>"
        L"<as:AuthenticodePublisher><as:X509SubjectName>CN=Juan Lang</as:X509SubjectName>"
        L"</as:AuthenticodePublisher></r:grant><r:issuer></r:issuer></r:license>";

    static const WCHAR kExpectedEmptyAttrs[] =
        L"<r:license xmlns:r=\"urn:mpeg:mpeg21:2003:01-REL-R-NS\" "
        L"xmlns:as=\"http://schemas.microsoft.com/windows/pki/2005/Authenticode\">"
        L"<r:grant><as:ManifestInformation Hash=\"01abf0\" Description=\"\" Url=\"\">"
        L"<as:assemblyIdentity name=\"Example\"></as:assemblyIdentity>"
        L"</as:ManifestInformation><as:SignedBy></as:SignedBy>"
        L"<as:AuthenticodePublisher><as:X509SubjectName>CN=Juan Lang</as:X509SubjectName>"
        L"</as:AuthenticodePublisher></r:grant><r:issuer></r:issuer></r:license>";

    static const WCHAR kExpectedDescOnly[] =
        L"<r:license xmlns:r=\"urn:mpeg:mpeg21:2003:01-REL-R-NS\" "
        L"xmlns:as=\"http://schemas.microsoft.com/windows/pki/2005/Authenticode\">"
        L"<r:grant><as:ManifestInformation Hash=\"01abf0\" Description=\"Sample\" Url=\"\">"
        L"<as:assemblyIdentity name=\"Example\"></as:assemblyIdentity>"
        L"</as:ManifestInformation><as:SignedBy></as:SignedBy>"
        L"<as:AuthenticodePublisher><as:X509SubjectName>CN=Juan Lang</as:X509SubjectName>"
        L"</as:AuthenticodePublisher></r:grant><r:issuer></r:issuer></r:license>";

    static const WCHAR kExpectedUrlOnly[] =
        L"<r:license xmlns:r=\"urn:mpeg:mpeg21:2003:01-REL-R-NS\" "
        L"xmlns:as=\"http://schemas.microsoft.com/windows/pki/2005/Authenticode\">"
        L"<r:grant><as:ManifestInformation Hash=\"01abf0\" Description=\"\" "
        L"Url=\"https://example.invalid\">"
        L"<as:assemblyIdentity name=\"Example\"></as:assemblyIdentity>"
        L"</as:ManifestInformation><as:SignedBy></as:SignedBy>"
        L"<as:AuthenticodePublisher><as:X509SubjectName>CN=Juan Lang</as:X509SubjectName>"
        L"</as:AuthenticodePublisher></r:grant><r:issuer></r:issuer></r:license>";

    BYTE hash_bytes[3] = { 0x01u, 0xabu, 0xf0u };
    CRYPT_DATA_BLOB hash;
    hash.cbData = (DWORD)sizeof(hash_bytes);
    hash.pbData = hash_bytes;

    /* 1. Full signer with Description and Url. */
    AXL_LICENSE_SIGNER signer;
    memset(&signer, 0, sizeof(signer));
    signer.cbSize = (DWORD)sizeof(signer);
    signer.pCertContext = cert;
    signer.pwszDescription = kDesc;
    signer.pwszDescriptionUrl = kUrl;

    LPWSTR out = NULL;
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0u, &out) == S_OK);
    CHECK(verify_license_out(heap, out, kExpectedFull));

    /* 2. Null descriptions and empty attribute values. */
    signer.pwszDescription = NULL;
    signer.pwszDescriptionUrl = NULL;
    out = NULL;
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0u, &out) == S_OK);
    CHECK(verify_license_out(heap, out, kExpectedEmptyAttrs));

    signer.pwszDescription = kEmpty;
    signer.pwszDescriptionUrl = kEmpty;
    out = NULL;
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0u, &out) == S_OK);
    CHECK(verify_license_out(heap, out, kExpectedEmptyAttrs));

    signer.pwszDescription = kDesc;
    signer.pwszDescriptionUrl = NULL;
    out = NULL;
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0u, &out) == S_OK);
    CHECK(verify_license_out(heap, out, kExpectedDescOnly));

    signer.pwszDescription = NULL;
    signer.pwszDescriptionUrl = kUrl;
    out = NULL;
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0u, &out) == S_OK);
    CHECK(verify_license_out(heap, out, kExpectedUrlOnly));

    /* 3. Negative paths: nonzero flags, cbSize < 0x30, null cert, null args; *out untouched. */
    LPWSTR const sentinel = (LPWSTR)(uintptr_t)0x12345678u;

    memset(&signer, 0, sizeof(signer));
    signer.cbSize = (DWORD)sizeof(signer);
    signer.pCertContext = cert;
    signer.pwszDescription = kDesc;
    signer.pwszDescriptionUrl = kUrl;

    out = sentinel;
    CHECK(pCreateLicense(&signer, kManifest, &hash, 1u, &out) == E_INVALIDARG);
    CHECK(out == sentinel);

    out = sentinel;
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0x80000000u, &out) == E_INVALIDARG);
    CHECK(out == sentinel);

    signer.cbSize = 0u;
    out = sentinel;
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0u, &out) == E_INVALIDARG);
    CHECK(out == sentinel);

    signer.cbSize = 0x2cu;
    out = sentinel;
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0u, &out) == E_INVALIDARG);
    CHECK(out == sentinel);

    signer.cbSize = 0x2fu;
    out = sentinel;
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0u, &out) == E_INVALIDARG);
    CHECK(out == sentinel);

    signer.cbSize = (DWORD)sizeof(signer);
    signer.pCertContext = NULL;
    out = sentinel;
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0u, &out) == HR_CRYPT_E_NOT_FOUND);
    CHECK(out == sentinel);

    signer.pCertContext = cert;
    out = sentinel;
    CHECK(pCreateLicense(NULL, kManifest, &hash, 0u, &out) == E_INVALIDARG);
    CHECK(out == sentinel);

    out = sentinel;
    CHECK(pCreateLicense(&signer, NULL, &hash, 0u, &out) == E_INVALIDARG);
    CHECK(out == sentinel);

    out = sentinel;
    CHECK(pCreateLicense(&signer, kManifest, NULL, 0u, &out) == E_INVALIDARG);
    CHECK(out == sentinel);

    HRESULT hr_null_out = pCreateLicense(&signer, kManifest, &hash, 0u, NULL);
    CHECK(hr_null_out == E_INVALIDARG);

    /* 4. Unaligned (+1) inputs and output with canary verification. */
    BYTE raw_signer[sizeof(AXL_LICENSE_SIGNER) + 4];
    BYTE raw_manifest[sizeof(kManifest) + 4];
    BYTE raw_desc[sizeof(kDesc) + 4];
    BYTE raw_url[sizeof(kUrl) + 4];
    BYTE raw_hash_bytes[sizeof(hash_bytes) + 4];
    BYTE raw_hash_blob[sizeof(CRYPT_DATA_BLOB) + 4];
    BYTE raw_out[sizeof(LPWSTR) + 4];

    memset(raw_signer, 0xA5, sizeof(raw_signer));
    memset(raw_manifest, 0xA5, sizeof(raw_manifest));
    memset(raw_desc, 0xA5, sizeof(raw_desc));
    memset(raw_url, 0xA5, sizeof(raw_url));
    memset(raw_hash_bytes, 0xA5, sizeof(raw_hash_bytes));
    memset(raw_hash_blob, 0xA5, sizeof(raw_hash_blob));
    memset(raw_out, 0x5A, sizeof(raw_out));

    memcpy(raw_manifest + 1, kManifest, sizeof(kManifest));
    memcpy(raw_desc + 1, kDesc, sizeof(kDesc));
    memcpy(raw_url + 1, kUrl, sizeof(kUrl));
    memcpy(raw_hash_bytes + 1, hash_bytes, sizeof(hash_bytes));

    CRYPT_DATA_BLOB unaligned_hash;
    unaligned_hash.cbData = (DWORD)sizeof(hash_bytes);
    unaligned_hash.pbData = raw_hash_bytes + 1;
    memcpy(raw_hash_blob + 1, &unaligned_hash, sizeof(unaligned_hash));

    AXL_LICENSE_SIGNER unaligned_signer;
    memset(&unaligned_signer, 0, sizeof(unaligned_signer));
    unaligned_signer.cbSize = (DWORD)sizeof(unaligned_signer);
    unaligned_signer.pCertContext = cert;
    unaligned_signer.pwszDescription = (LPCWSTR)(const void *)(raw_desc + 1);
    unaligned_signer.pwszDescriptionUrl = (LPCWSTR)(const void *)(raw_url + 1);
    memcpy(raw_signer + 1, &unaligned_signer, sizeof(unaligned_signer));

    CHECK(pCreateLicense(
        raw_signer + 1,
        (LPCWSTR)(const void *)(raw_manifest + 1),
        (const CRYPT_DATA_BLOB *)(const void *)(raw_hash_blob + 1),
        0u,
        (LPWSTR *)(void *)(raw_out + 1)
    ) == S_OK);
    CHECK(raw_signer[0] == 0xA5 && raw_signer[sizeof(AXL_LICENSE_SIGNER) + 1] == 0xA5);
    CHECK(raw_out[0] == 0x5A && raw_out[sizeof(LPWSTR) + 1] == 0x5A);

    LPWSTR unaligned_out_val = NULL;
    memcpy(&unaligned_out_val, raw_out + 1, sizeof(unaligned_out_val));
    CHECK(verify_license_out(heap, unaligned_out_val, kExpectedFull));

    /* Failing unaligned call must leave unaligned *out sentinel and canaries untouched. */
    memcpy(raw_out + 1, &sentinel, sizeof(sentinel));
    CHECK(pCreateLicense(
        raw_signer + 1,
        (LPCWSTR)(const void *)(raw_manifest + 1),
        (const CRYPT_DATA_BLOB *)(const void *)(raw_hash_blob + 1),
        1u,
        (LPWSTR *)(void *)(raw_out + 1)
    ) == E_INVALIDARG);
    memcpy(&unaligned_out_val, raw_out + 1, sizeof(unaligned_out_val));
    CHECK(unaligned_out_val == sentinel);
    CHECK(raw_out[0] == 0x5A && raw_out[sizeof(LPWSTR) + 1] == 0x5A);

    /* 5. Guard-page (0x4000 PAGE_NOACCESS) exact-fit positive and negative checks. */
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE
    );
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    /* 5a. Exact-fit positive: each operand placed flush against guard page. */
    BYTE *exact_signer = guard - sizeof(AXL_LICENSE_SIGNER);
    memcpy(exact_signer, &signer, sizeof(signer));
    out = NULL;
    CHECK(pCreateLicense(exact_signer, kManifest, &hash, 0u, &out) == S_OK);
    CHECK(verify_license_out(heap, out, kExpectedFull));

    BYTE *exact_hash_blob = guard - sizeof(CRYPT_DATA_BLOB);
    memcpy(exact_hash_blob, &hash, sizeof(hash));
    out = NULL;
    CHECK(pCreateLicense(&signer, kManifest, (const CRYPT_DATA_BLOB *)(const void *)exact_hash_blob, 0u, &out) == S_OK);
    CHECK(verify_license_out(heap, out, kExpectedFull));

    BYTE *exact_hash_data = guard - sizeof(hash_bytes);
    memcpy(exact_hash_data, hash_bytes, sizeof(hash_bytes));
    CRYPT_DATA_BLOB edge_hash = { (DWORD)sizeof(hash_bytes), exact_hash_data };
    out = NULL;
    CHECK(pCreateLicense(&signer, kManifest, &edge_hash, 0u, &out) == S_OK);
    CHECK(verify_license_out(heap, out, kExpectedFull));

    BYTE *exact_manifest = guard - sizeof(kManifest);
    memcpy(exact_manifest, kManifest, sizeof(kManifest));
    out = NULL;
    CHECK(pCreateLicense(&signer, (LPCWSTR)(const void *)exact_manifest, &hash, 0u, &out) == S_OK);
    CHECK(verify_license_out(heap, out, kExpectedFull));

    BYTE *exact_desc = guard - sizeof(kDesc);
    memcpy(exact_desc, kDesc, sizeof(kDesc));
    AXL_LICENSE_SIGNER edge_signer = signer;
    edge_signer.pwszDescription = (LPCWSTR)(const void *)exact_desc;
    out = NULL;
    CHECK(pCreateLicense(&edge_signer, kManifest, &hash, 0u, &out) == S_OK);
    CHECK(verify_license_out(heap, out, kExpectedFull));

    BYTE *exact_url = guard - sizeof(kUrl);
    memcpy(exact_url, kUrl, sizeof(kUrl));
    edge_signer = signer;
    edge_signer.pwszDescriptionUrl = (LPCWSTR)(const void *)exact_url;
    out = NULL;
    CHECK(pCreateLicense(&edge_signer, kManifest, &hash, 0u, &out) == S_OK);
    CHECK(verify_license_out(heap, out, kExpectedFull));

    LPWSTR *exact_out = (LPWSTR *)(void *)(guard - sizeof(LPWSTR));
    *exact_out = NULL;
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0u, exact_out) == S_OK);
    CHECK(verify_license_out(heap, *exact_out, kExpectedFull));

    /* 5b. Negative guard-page probes: unreadable/straddling inputs and unwritable output. */
    HRESULT hr;

    out = sentinel;
    hr = pCreateLicense(guard, kManifest, &hash, 0u, &out);
    CHECK((hr == E_INVALIDARG || hr == E_POINTER) && out == sentinel);

    BYTE *trunc_signer = guard - 0x20u;
    memset(trunc_signer, 0, 0x20u);
    DWORD trunc_sz = (DWORD)sizeof(AXL_LICENSE_SIGNER);
    memcpy(trunc_signer, &trunc_sz, sizeof(trunc_sz));
    memcpy(trunc_signer + 0x10u, &cert, sizeof(cert));
    out = sentinel;
    hr = pCreateLicense(trunc_signer, kManifest, &hash, 0u, &out);
    CHECK((hr == E_INVALIDARG || hr == E_POINTER) && out == sentinel);

    out = sentinel;
    hr = pCreateLicense(&signer, (LPCWSTR)(const void *)guard, &hash, 0u, &out);
    CHECK((hr == E_INVALIDARG || hr == E_POINTER) && out == sentinel);

    out = sentinel;
    hr = pCreateLicense(&signer, kManifest, (const CRYPT_DATA_BLOB *)(const void *)guard, 0u, &out);
    CHECK((hr == E_INVALIDARG || hr == E_POINTER) && out == sentinel);

    *(guard - 1) = 0x01u;
    CRYPT_DATA_BLOB straddle_hash = { 3u, guard - 1 };
    out = sentinel;
    hr = pCreateLicense(&signer, kManifest, &straddle_hash, 0u, &out);
    CHECK((hr == E_INVALIDARG || hr == E_POINTER) && out == sentinel);

    edge_signer = signer;
    edge_signer.pwszDescription = (LPCWSTR)(const void *)guard;
    out = sentinel;
    hr = pCreateLicense(&edge_signer, kManifest, &hash, 0u, &out);
    CHECK((hr == E_INVALIDARG || hr == E_POINTER) && out == sentinel);

    edge_signer = signer;
    edge_signer.pwszDescriptionUrl = (LPCWSTR)(const void *)guard;
    out = sentinel;
    hr = pCreateLicense(&edge_signer, kManifest, &hash, 0u, &out);
    CHECK((hr == E_INVALIDARG || hr == E_POINTER) && out == sentinel);

    hr = pCreateLicense(&signer, kManifest, &hash, 0u, (LPWSTR *)(void *)guard);
    CHECK(hr == E_INVALIDARG || hr == E_POINTER);

    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    out = sentinel;
    hash.cbData = 0x20000000u;
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0u, &out) == HRESULT_FROM_WIN32(ERROR_ARITHMETIC_OVERFLOW));
    CHECK(out == sentinel);
    hash.cbData = sizeof(hash_bytes);
    CHECK(CertFreeCertificateContext(cert));
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0u, &out) == HR_CRYPT_E_NOT_FOUND);
    CHECK(out == sentinel);
    /* Change only the subject OID from commonName to organizationName. */
    CHECK(cert_der[97] == 3);
    cert_der[97] = 10;
    signer.pCertContext = CertCreateCertificateContext(X509_ASN_ENCODING, cert_der, cert_der_len);
    CHECK(signer.pCertContext);
    CHECK(pCreateLicense(&signer, kManifest, &hash, 0u, &out) == E_NOTIMPL);
    CHECK(out == sentinel && CertFreeCertificateContext(signer.pCertContext));
    CHECK(FreeLibrary(mscorwks));

    puts("PASS zero_axl608");
    return 0;
}
