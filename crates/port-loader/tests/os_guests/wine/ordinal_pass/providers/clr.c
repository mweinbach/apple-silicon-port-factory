// Dynamic Win64 guest test for CLR StrongName signing, AXL token/cleanup,
// and Fusion cache exports on mscoree.dll and mscorwks.dll.
// Synthetic metadata-only PE32+ image; no executable code or host keys.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>

typedef BOOLEAN (WINAPI *sn_keygen_fn)(LPCWSTR, DWORD, BYTE **, ULONG *);
typedef BOOLEAN (WINAPI *sn_keygen_ex_fn)(LPCWSTR, DWORD, DWORD, BYTE **, ULONG *);
typedef BOOLEAN (WINAPI *sn_install_fn)(LPCWSTR, const BYTE *, ULONG);
typedef BOOLEAN (WINAPI *sn_delete_fn)(LPCWSTR);
typedef BOOLEAN (WINAPI *sn_getpub_fn)(LPCWSTR, const BYTE *, ULONG, BYTE **, ULONG *);
typedef BOOLEAN (WINAPI *sn_sign_fn)(LPCWSTR, LPCWSTR, const BYTE *, ULONG, BYTE **, ULONG *);
typedef BOOLEAN (WINAPI *sn_sign_ex_fn)(LPCWSTR, LPCWSTR, const BYTE *, ULONG, BYTE **, ULONG *, DWORD);
typedef BOOLEAN (WINAPI *sn_verify_fn)(LPCWSTR, DWORD, DWORD *);
typedef BOOLEAN (WINAPI *sn_token_fn)(const BYTE *, ULONG, BYTE **, ULONG *);
typedef BOOLEAN (WINAPI *sn_size_fn)(const BYTE *, ULONG, ULONG *);
typedef void (WINAPI *sn_free_fn)(BYTE *);
typedef HRESULT (WINAPI *sn_err_fn)(void);

typedef HRESULT (WINAPI *axl_blob_fn)(const CRYPT_DATA_BLOB *, LPWSTR *);
typedef HRESULT (WINAPI *axl_rsa_fn)(const CRYPT_DATA_BLOB *, const CRYPT_DATA_BLOB *, LPWSTR *);
typedef HRESULT (WINAPI *axl_free_fn)(void *);
typedef HRESULT (WINAPI *fusion_void_fn)(void);

typedef struct _AXL_SIGNER_INFO {
    DWORD cbSize;
    HRESULT dwError;
    ALG_ID algHash;
    LPWSTR pwszHash;
    LPWSTR pwszDescription;
    LPWSTR pwszDescriptionUrl;
    void *pChainContext;
} AXL_SIGNER_INFO;

typedef struct _AXL_TIMESTAMPER_INFO {
    DWORD cbSize;
    HRESULT dwError;
    ALG_ID algHash;
    FILETIME ftTimestamp;
    void *pChainContext;
} AXL_TIMESTAMPER_INFO;

// Synthetic PE32+ metadata-only assembly with 160-byte public key slot at +783
// and 128-byte strong-name signature slot at +1280 (initially unsigned).
static BYTE delay_image[1536] = {
    [0]=0x4d, [1]=0x5a, [60]=0x80, [128]=0x50, [129]=0x45, [132]=0x64, [133]=0x86,
    [134]=0x01, [148]=0xf0, [150]=0x22, [151]=0x20, [152]=0x0b, [153]=0x02, [179]=0x40,
    [180]=0x01, [185]=0x10, [189]=0x02, [209]=0x20, [213]=0x02, [220]=0x03, [260]=0x10,
    [377]=0x10, [380]=0x48, [392]=0x2e, [393]=0x6d, [394]=0x65, [395]=0x74, [396]=0x61,
    [401]=0x04, [405]=0x10, [409]=0x04, [413]=0x02, [428]=0x40, [431]=0x40, [512]=0x48,
    [516]=0x02, [518]=0x05, [520]=0x80, [521]=0x10, [524]=0x30, [525]=0x01, [528]=0x01,
    [545]=0x13, [548]=0x80, [640]=0x42, [641]=0x53, [642]=0x4a, [643]=0x42, [644]=0x01,
    [646]=0x01, [652]=0x0c, [656]=0x76, [657]=0x34, [658]=0x2e, [659]=0x30, [660]=0x2e,
    [661]=0x33, [662]=0x30, [663]=0x33, [664]=0x31, [665]=0x39, [670]=0x03, [672]=0x50,
    [676]=0x34, [680]=0x23, [681]=0x7e, [684]=0x84, [688]=0x08, [692]=0x23, [693]=0x53,
    [694]=0x74, [695]=0x72, [696]=0x69, [697]=0x6e, [698]=0x67, [699]=0x73, [704]=0x8c,
    [708]=0xa4, [712]=0x23, [713]=0x42, [714]=0x6c, [715]=0x6f, [716]=0x62, [724]=0x02,
    [727]=0x01, [732]=0x01, [744]=0x01, [748]=0x04, [749]=0x80, [752]=0x01, [760]=0x01,
    [764]=0x01, [766]=0x01, [773]=0x50, [774]=0x72, [775]=0x6f, [776]=0x62, [777]=0x65,
    [781]=0x80, [782]=0xa0,
};

static size_t b64_encode(const BYTE *in, size_t len, char *out) {
    static const char tbl[] =
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    size_t j = 0;
    for (size_t i = 0; i < len; i += 3) {
        DWORD v = ((DWORD)in[i]) << 16;
        if (i + 1 < len) v |= ((DWORD)in[i + 1]) << 8;
        if (i + 2 < len) v |= (DWORD)in[i + 2];
        out[j++] = tbl[(v >> 18) & 63];
        out[j++] = tbl[(v >> 12) & 63];
        out[j++] = (i + 1 < len) ? tbl[(v >> 6) & 63] : '=';
        out[j++] = (i + 2 < len) ? tbl[v & 63] : '=';
    }
    out[j] = 0;
    return j;
}

static BOOL write_file_bytes(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(f, data, len, &written, NULL);
    CloseHandle(f);
    return ok && written == len;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    HMODULE core = LoadLibraryW(L"mscorwks.dll");
    HMODULE fus = LoadLibraryW(L"fusion.dll");
    CHECK(shim && core && fus);

    /* Each DLL has its own PE thunks, even for a shared Rust provider. */
    const char *shared_sn[] = {
        "StrongNameKeyGen", "StrongNameKeyGenEx", "StrongNameKeyInstall",
        "StrongNameKeyDelete", "StrongNameGetPublicKey",
        "StrongNameSignatureGeneration", "StrongNameSignatureGenerationEx"
    };
    for (size_t i = 0; i < sizeof(shared_sn) / sizeof(*shared_sn); ++i) {
        FARPROC p1 = GetProcAddress(shim, shared_sn[i]);
        FARPROC p2 = GetProcAddress(core, shared_sn[i]);
        CHECK(p1 && p2);
    }

    const char *shared_fus[] = {
        "InitializeFusion", "ClearDownloadCache", "NukeDownloadedCache"
    };
    for (size_t i = 0; i < sizeof(shared_fus) / sizeof(*shared_fus); ++i) {
        FARPROC p1 = GetProcAddress(fus, shared_fus[i]);
        FARPROC p2 = GetProcAddress(core, shared_fus[i]);
        CHECK(p1 && p2);
    }

    sn_keygen_fn keygen = (sn_keygen_fn)(void *)GetProcAddress(shim, "StrongNameKeyGen");
    sn_keygen_ex_fn keygen_ex = (sn_keygen_ex_fn)(void *)GetProcAddress(core, "StrongNameKeyGenEx");
    sn_install_fn key_install = (sn_install_fn)(void *)GetProcAddress(core, "StrongNameKeyInstall");
    sn_delete_fn key_delete = (sn_delete_fn)(void *)GetProcAddress(shim, "StrongNameKeyDelete");
    sn_getpub_fn get_pub = (sn_getpub_fn)(void *)GetProcAddress(shim, "StrongNameGetPublicKey");
    sn_sign_fn sign_asm = (sn_sign_fn)(void *)GetProcAddress(shim, "StrongNameSignatureGeneration");
    sn_sign_ex_fn sign_ex = (sn_sign_ex_fn)(void *)GetProcAddress(core, "StrongNameSignatureGenerationEx");
    sn_verify_fn verify_asm = (sn_verify_fn)(void *)GetProcAddress(shim, "StrongNameSignatureVerification");
    sn_token_fn token_pub = (sn_token_fn)(void *)GetProcAddress(shim, "StrongNameTokenFromPublicKey");
    sn_size_fn sig_size = (sn_size_fn)(void *)GetProcAddress(shim, "StrongNameSignatureSize");
    sn_free_fn sn_free = (sn_free_fn)(void *)GetProcAddress(shim, "StrongNameFreeBuffer");
    sn_err_fn sn_err = (sn_err_fn)(void *)GetProcAddress(shim, "StrongNameErrorInfo");
    CHECK(verify_asm && token_pub && sig_size && sn_free && sn_err);

    // Negative controls on keygen and container deletion.
    CHECK(!keygen(NULL, 0, NULL, NULL) && sn_err() == E_INVALIDARG);
    CHECK(!key_delete(L"WineMissingContainer") && sn_err() == (HRESULT)0x80090016);
    BYTE *bad_blob = NULL;
    ULONG bad_len = 0;
    CHECK(!keygen_ex(NULL, 0, 128, &bad_blob, &bad_len) && sn_err() == E_INVALIDARG);

    // Generate a 1024-bit keypair, keep in container, and verify duplicate rejection.
    BYTE *priv_blob = NULL;
    ULONG priv_len = 0;
    CHECK(keygen(L"WineTestKeyA", 1, &priv_blob, &priv_len));
    CHECK(priv_blob && priv_len == 596);
    CHECK(!keygen(L"winetestkeya", 1, NULL, NULL) && sn_err() == (HRESULT)0x8009000f);

    // Generate a 2048-bit ephemeral keypair and verify public key size (12 + 20 + 256 = 288).
    BYTE *priv2048 = NULL;
    ULONG priv2048_len = 0;
    CHECK(keygen_ex(NULL, 0, 2048, &priv2048, &priv2048_len));
    CHECK(priv2048 && priv2048_len > 1000);
    BYTE *pub2048 = NULL;
    ULONG pub2048_len = 0;
    CHECK(get_pub(NULL, priv2048, priv2048_len, &pub2048, &pub2048_len));
    CHECK(pub2048 && pub2048_len == 288);
    sn_free(pub2048);

    // Extract 1024-bit public key from both container and blob, verify identical.
    BYTE *pub_blob = NULL;
    ULONG pub_len = 0;
    CHECK(get_pub(L"WineTestKeyA", NULL, 0, &pub_blob, &pub_len));
    CHECK(pub_blob && pub_len == 160);

    BYTE *pub_blob2 = NULL;
    ULONG pub_len2 = 0;
    CHECK(get_pub(NULL, priv_blob, priv_len, &pub_blob2, &pub_len2));
    CHECK(pub_len2 == pub_len && memcmp(pub_blob, pub_blob2, pub_len) == 0);
    sn_free(pub_blob2);

    // Install into a second container and test size query (wszFilePath == NULL).
    CHECK(key_install(L"WineTestKeyB", priv_blob, priv_len));
    BYTE unaligned_len[6] = {0x5a, 0, 0, 0, 0, 0x5a};
    ULONG *u_len = (ULONG *)(unaligned_len + 1);
    CHECK(sign_asm(NULL, L"WineTestKeyB", NULL, 0, NULL, u_len));
    ULONG queried = 0;
    memcpy(&queried, u_len, sizeof(queried));
    CHECK(queried == 128 && unaligned_len[0] == 0x5a && unaligned_len[5] == 0x5a);

    // Prepare delay-signed assembly file on guest drive, verify unsigned fails,
    // sign detached, sign in-place, then verify signature succeeds.
    memcpy(delay_image + 783, pub_blob, 160);
    memset(delay_image + 1280, 0, 128);
    delay_image[528] = 0x01; // clear COMIMAGE_FLAGS_STRONGNAMESIGNED

    WCHAR temp_dir[MAX_PATH];
    WCHAR asm_path[MAX_PATH];
    DWORD dlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(dlen > 0 && dlen < MAX_PATH - 32);
    swprintf(asm_path, MAX_PATH, L"%lswine_clr_sign.dll", temp_dir);
    CHECK(write_file_bytes(asm_path, delay_image, sizeof(delay_image)));

    DWORD ver_out = 99;
    CHECK(!verify_asm(asm_path, 1, &ver_out) && ver_out == 0);

    BYTE *detached = NULL;
    ULONG detached_len = 0;
    CHECK(sign_asm(asm_path, L"WineTestKeyB", NULL, 0, &detached, &detached_len));
    CHECK(detached && detached_len == 128);
    // File on disk must remain unsigned after detached query.
    CHECK(!verify_asm(asm_path, 1, &ver_out) && ver_out == 0);

    CHECK(sign_ex(asm_path, NULL, priv_blob, priv_len, NULL, u_len, 1));
    memcpy(&queried, u_len, sizeof(queried));
    CHECK(queried == 128 && unaligned_len[0] == 0x5a && unaligned_len[5] == 0x5a);
    CHECK(verify_asm(asm_path, 1, &ver_out) && ver_out == 1);

    // Wrong key fails normal signing, succeeds with SN_TEST_SIGN (0x2).
    BYTE *other_priv = NULL;
    ULONG other_len = 0;
    CHECK(keygen(NULL, 0, &other_priv, &other_len));
    CHECK(!sign_ex(asm_path, NULL, other_priv, other_len, NULL, NULL, 0));
    CHECK(sn_err() == (HRESULT)0x8013141e);
    BYTE *test_sig = NULL;
    ULONG test_sig_len = 0;
    CHECK(sign_ex(asm_path, NULL, other_priv, other_len, &test_sig, &test_sig_len, 2));
    CHECK(test_sig && test_sig_len == 128);
    sn_free(test_sig);
    sn_free(other_priv);
    sn_free(detached);

    // Compute StrongName token and verify AXL helpers match byte-for-byte.
    BYTE *sn_tok = NULL;
    ULONG sn_tok_len = 0;
    CHECK(token_pub(pub_blob, pub_len, &sn_tok, &sn_tok_len) && sn_tok_len == 8);
    WCHAR expected_hex[17];
    static const WCHAR whex[] = L"0123456789abcdef";
    for (int i = 0; i < 8; ++i) {
        expected_hex[2 * i] = whex[(sn_tok[i] >> 4) & 15];
        expected_hex[2 * i + 1] = whex[sn_tok[i] & 15];
    }
    expected_hex[16] = 0;
    sn_free(sn_tok);

    axl_blob_fn axl_blob = (axl_blob_fn)(void *)GetProcAddress(core, "_AxlPublicKeyBlobToPublicKeyToken");
    axl_rsa_fn axl_rsa = (axl_rsa_fn)(void *)GetProcAddress(core, "_AxlRSAKeyValueToPublicKeyToken");
    axl_free_fn free_signer = (axl_free_fn)(void *)GetProcAddress(core, "CertFreeAuthenticodeSignerInfo");
    axl_free_fn free_ts = (axl_free_fn)(void *)GetProcAddress(core, "CertFreeAuthenticodeTimestamperInfo");
    CHECK(axl_blob && axl_rsa && free_signer && free_ts);
    CHECK(!GetProcAddress(shim, "_AxlPublicKeyBlobToPublicKeyToken"));

    CRYPT_DATA_BLOB capi_blob = { pub_len - 12, pub_blob + 12 };
    BYTE unaligned_ptr[10];
    memset(unaligned_ptr, 0xee, sizeof(unaligned_ptr));
    LPWSTR *u_out = (LPWSTR *)(unaligned_ptr + 1);
    CHECK(axl_blob(&capi_blob, u_out) == S_OK);
    LPWSTR axl_tok1 = NULL;
    memcpy(&axl_tok1, u_out, sizeof(axl_tok1));
    CHECK(axl_tok1 && wcscmp(axl_tok1, expected_hex) == 0);
    CHECK(HeapFree(GetProcessHeap(), 0, axl_tok1));
    CHECK(unaligned_ptr[0] == 0xee && unaligned_ptr[9] == 0xee);

    // Build big-endian modulus & exponent from CAPI PUBLICKEYBLOB (pub_blob + 12).
    const BYTE *capi = pub_blob + 12;
    BYTE mod_be[128];
    for (int i = 0; i < 128; ++i) mod_be[i] = capi[20 + 127 - i];
    DWORD exp_val = 0;
    memcpy(&exp_val, capi + 16, 4);
    BYTE exp_be[4] = {
        (BYTE)(exp_val >> 24), (BYTE)(exp_val >> 16), (BYTE)(exp_val >> 8), (BYTE)exp_val
    };
    int exp_off = 0;
    while (exp_off < 3 && exp_be[exp_off] == 0) ++exp_off;
    char mod_b64[256], exp_b64[16];
    size_t mod_b64_len = b64_encode(mod_be, 128, mod_b64);
    size_t exp_b64_len = b64_encode(exp_be + exp_off, (size_t)(4 - exp_off), exp_b64);

    CRYPT_DATA_BLOB mod_desc = { (DWORD)mod_b64_len, (BYTE *)mod_b64 };
    CRYPT_DATA_BLOB exp_desc = { (DWORD)exp_b64_len, (BYTE *)exp_b64 };
    LPWSTR axl_tok2 = NULL;
    CHECK(axl_rsa(&mod_desc, &exp_desc, &axl_tok2) == S_OK);
    CHECK(axl_tok2 && wcscmp(axl_tok2, expected_hex) == 0);
    CHECK(HeapFree(GetProcessHeap(), 0, axl_tok2));

    CRYPT_DATA_BLOB bad_b64 = { 3, (BYTE *)"***" };
    LPWSTR err_out = (LPWSTR)(uintptr_t)0x1234;
    CHECK(axl_rsa(&bad_b64, &exp_desc, &err_out) == E_INVALIDARG && err_out == NULL);

    // CertFreeAuthenticodeSignerInfo & CertFreeAuthenticodeTimestamperInfo.
    CHECK(free_signer(NULL) == S_OK);
    CHECK(free_ts(NULL) == S_OK);
    AXL_SIGNER_INFO signer = {0};
    signer.cbSize = sizeof(signer);
    signer.pwszHash = (LPWSTR)HeapAlloc(GetProcessHeap(), 0, 16);
    signer.pwszDescription = (LPWSTR)HeapAlloc(GetProcessHeap(), 0, 16);
    signer.pwszDescriptionUrl = (LPWSTR)HeapAlloc(GetProcessHeap(), 0, 16);
    CHECK(signer.pwszHash && signer.pwszDescription && signer.pwszDescriptionUrl);
    CHECK(free_signer(&signer) == S_OK);
    CHECK(!signer.pwszHash && !signer.pwszDescription && !signer.pwszDescriptionUrl);
    signer.cbSize = 4;
    CHECK(free_signer(&signer) == E_INVALIDARG);

    AXL_TIMESTAMPER_INFO ts = {0};
    ts.cbSize = sizeof(ts);
    CHECK(free_ts(&ts) == S_OK);
    ts.cbSize = 4;
    CHECK(free_ts(&ts) == E_INVALIDARG);

    // Fusion initialization & download cache cleanup on mscorwks.dll.
    fusion_void_fn init_fus = (fusion_void_fn)(void *)GetProcAddress(core, "InitializeFusion");
    fusion_void_fn clear_dl = (fusion_void_fn)(void *)GetProcAddress(core, "ClearDownloadCache");
    fusion_void_fn nuke_dl = (fusion_void_fn)(void *)GetProcAddress(core, "NukeDownloadedCache");
    CHECK(init_fus() == S_OK);
    CreateDirectoryW(L"C:\\Windows", NULL);
    CreateDirectoryW(L"C:\\Windows\\assembly", NULL);
    CreateDirectoryW(L"C:\\Windows\\assembly\\Download", NULL);
    const WCHAR *dl_probe = L"C:\\Windows\\assembly\\Download\\probe.tmp";
    CHECK(write_file_bytes(dl_probe, (const BYTE *)"ok", 2));
    CHECK(clear_dl() == S_OK);
    CHECK(GetFileAttributesW(dl_probe) == INVALID_FILE_ATTRIBUTES);
    CHECK(write_file_bytes(dl_probe, (const BYTE *)"ok", 2));
    CHECK(nuke_dl() == S_OK);
    CHECK(GetFileAttributesW(dl_probe) == INVALID_FILE_ATTRIBUTES);

    // Final cleanup.
    DeleteFileW(asm_path);
    sn_free(priv2048);
    sn_free(pub_blob);
    sn_free(priv_blob);
    CHECK(key_delete(L"WineTestKeyA"));
    CHECK(key_delete(L"WineTestKeyB"));
    CHECK(!key_delete(L"WineTestKeyA") && sn_err() == (HRESULT)0x80090016);

    puts("PASS clr");
    return 0;
}
