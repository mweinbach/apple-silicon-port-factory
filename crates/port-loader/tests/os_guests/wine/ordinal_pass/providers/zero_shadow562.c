// Verified Win64 dynamic guest test for mscorwks.dll!DeleteShadowCache:
//   HRESULT WINAPI DeleteShadowCache(LPCWSTR base, LPCWSTR app)
//
// Retail AMD64 reference: mscorwks.dll 2.0.50727 (ImageBase 0x6427f330000):
// - DeleteShadowCache (RVA 0x6bead0, VA 0x6427f9eead0):
//   * NULL or empty base/app -> E_INVALIDARG (0x80070057).
//   * Creates an IApplicationContext with CACHE_BASE=base, APP_NAME=app;
//     GetAppCacheDirectory (VA 0x6427f5ab054) strips any trailing backslash from
//     CACHE_BASE and forms "%ws\\%ws" (base\app).
//   * Enumerates ASM_CACHE_DOWNLOAD (4) under base\app\assembly\dl3\<parent>\<leaf>.
//     Missing base/app/dl3 or malformed entries (missing/empty/truncated
//     __AssemblyInfo__.ini, malformed <8hex>_<8hex> leaf name, missing payload,
//     stray files) are skipped untouched and return S_OK.
//   * For each enumerated entry, RetrieveFromDir recomputes <parent> via RVA
//     0x27f048 (VA 0x6427f5af048): formats "%ws%ws" (base\app concatenated with
//     codebaseURL), ASCII-lowercases the concatenated string (VA 0x6427f5d2c68),
//     hashes the UTF-16LE bytes including the trailing UTF-16 NUL with CALG_SHA1,
//     and formats the first 4 SHA-1 bytes as 8 lowercase hex characters.
//   * Wrong <parent> hash causes lookup to return S_FALSE (1), leaving the entry
//     untouched.
//   * Matched entry deletes the payload file, removes the leaf directory, and
//     attempts RemoveDirectoryW on <parent> (removing it if empty, preserving
//     siblings). A locked payload (ERROR_SHARING_VIOLATION / 0x80070020) marks
//     partial completion, continues deleting unlocked entries, and returns
//     S_FALSE; closing the handle and retrying removes it and returns S_OK.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define Z_PATH_CAP              512u
#define Z_PROV_RSA_FULL         1u
#define Z_CRYPT_VERIFYCONTEXT   0xF0000000u
#define Z_CALG_SHA1             0x00008004u
#define Z_HP_HASHVAL            0x00000002u
#define Z_HP_HASHSIZE           0x00000004u

#define Z_LEAF_NAME             L"01234567_01d00000"
#define Z_INI_NAME              L"__AssemblyInfo__.ini"
#define Z_SAMPLE_DLL            L"Sample.dll"
#define Z_SAMPLE_INFO           L"Sample,1.2.3.4,,"
#define Z_SAMPLE_CODEBASE       L"file:///C:/example/Sample.dll"

typedef ULONG_PTR Z_HCRYPTPROV;
typedef ULONG_PTR Z_HCRYPTHASH;
typedef ULONG_PTR Z_HCRYPTKEY;

typedef HRESULT (WINAPI *PFN_DeleteShadowCache)(LPCWSTR base, LPCWSTR app);
typedef BOOL (WINAPI *PFN_CryptAcquireContextW)(
    Z_HCRYPTPROV *phProv, LPCWSTR szContainer, LPCWSTR szProvider,
    DWORD dwProvType, DWORD dwFlags);
typedef BOOL (WINAPI *PFN_CryptReleaseContext)(Z_HCRYPTPROV hProv, DWORD dwFlags);
typedef BOOL (WINAPI *PFN_CryptCreateHash)(
    Z_HCRYPTPROV hProv, DWORD Algid, Z_HCRYPTKEY hKey, DWORD dwFlags,
    Z_HCRYPTHASH *phHash);
typedef BOOL (WINAPI *PFN_CryptHashData)(
    Z_HCRYPTHASH hHash, const BYTE *pbData, DWORD dwDataLen, DWORD dwFlags);
typedef BOOL (WINAPI *PFN_CryptGetHashParam)(
    Z_HCRYPTHASH hHash, DWORD dwParam, BYTE *pbData, DWORD *pdwDataLen,
    DWORD dwFlags);
typedef BOOL (WINAPI *PFN_CryptDestroyHash)(Z_HCRYPTHASH hHash);

typedef struct {
    PFN_CryptAcquireContextW acquire;
    PFN_CryptReleaseContext  release;
    PFN_CryptCreateHash      create_hash;
    PFN_CryptHashData        hash_data;
    PFN_CryptGetHashParam    get_param;
    PFN_CryptDestroyHash     destroy_hash;
} Z_CryptoApi;

static int copy_wstr(WCHAR *dst, size_t cap, LPCWSTR src) {
    size_t len = wcslen(src);
    if (len + 1u > cap) return 0;
    memcpy(dst, src, (len + 1u) * sizeof(WCHAR));
    return 1;
}

static int append_wstr(WCHAR *dst, size_t cap, LPCWSTR src) {
    size_t dlen = wcslen(dst);
    size_t slen = wcslen(src);
    if (dlen + slen + 1u > cap) return 0;
    memcpy(dst + dlen, src, (slen + 1u) * sizeof(WCHAR));
    return 1;
}

static int join_path(WCHAR *dst, size_t cap, LPCWSTR a, LPCWSTR b) {
    size_t alen = wcslen(a);
    while (alen > 0u && (a[alen - 1u] == L'\\' || a[alen - 1u] == L'/')) {
        alen--;
    }
    size_t blen = wcslen(b);
    if (alen + 1u + blen + 1u > cap) return 0;
    memcpy(dst, a, alen * sizeof(WCHAR));
    dst[alen] = L'\\';
    memcpy(dst + alen + 1u, b, (blen + 1u) * sizeof(WCHAR));
    return 1;
}

static void u32_to_dec_w(DWORD val, WCHAR out[16]) {
    WCHAR rev[16];
    size_t n = 0u;
    if (val == 0u) {
        out[0] = L'0';
        out[1] = L'\0';
        return;
    }
    while (val > 0u) {
        rev[n++] = (WCHAR)(L'0' + (val % 10u));
        val /= 10u;
    }
    for (size_t i = 0u; i < n; i++) {
        out[i] = rev[n - 1u - i];
    }
    out[n] = L'\0';
}

static void bytes_to_lower_hex_w(const BYTE *src, size_t count, WCHAR *out) {
    static const WCHAR kHex[16] = {
        L'0', L'1', L'2', L'3', L'4', L'5', L'6', L'7',
        L'8', L'9', L'a', L'b', L'c', L'd', L'e', L'f'
    };
    for (size_t i = 0u; i < count; i++) {
        out[i * 2u]      = kHex[(src[i] >> 4) & 0x0Fu];
        out[i * 2u + 1u] = kHex[src[i] & 0x0Fu];
    }
    out[count * 2u] = L'\0';
}

static int is_lower_hex8(LPCWSTR s) {
    if (wcslen(s) != 8u) return 0;
    for (size_t i = 0u; i < 8u; i++) {
        WCHAR c = s[i];
        int ok = (c >= L'0' && c <= L'9') || (c >= L'a' && c <= L'f');
        if (!ok) return 0;
    }
    return 1;
}

static int path_exists(LPCWSTR path) {
    return GetFileAttributesW(path) != INVALID_FILE_ATTRIBUTES;
}

static int dir_exists(LPCWSTR path) {
    DWORD attr = GetFileAttributesW(path);
    return attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY) != 0u;
}

static int file_exists(LPCWSTR path) {
    DWORD attr = GetFileAttributesW(path);
    return attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY) == 0u;
}

static int ensure_dir(LPCWSTR path) {
    if (CreateDirectoryW(path, NULL)) return 1;
    return GetLastError() == ERROR_ALREADY_EXISTS && dir_exists(path);
}

static int write_raw_file(LPCWSTR path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0u, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0u;
    BOOL ok = TRUE;
    if (len > 0u) {
        ok = WriteFile(h, data, len, &written, NULL) && (written == len);
    }
    BOOL closed = CloseHandle(h);
    return ok && closed;
}

static int write_ascii_file(LPCWSTR path, const char *text) {
    return write_raw_file(path, text, (DWORD)strlen(text));
}

// Writes two UTF-16LE NUL-terminated strings back-to-back, matching retail
// __AssemblyInfo__.ini format (mscorwks.dll VA 0x6427f57e953..0x6427f57ea2d).
static int write_assembly_info_pair(LPCWSTR ini_path, LPCWSTR first_str, LPCWSTR second_str) {
    size_t len1 = wcslen(first_str) + 1u;
    size_t len2 = wcslen(second_str) + 1u;
    WCHAR buf[512];
    if (len1 + len2 > 512u) return 0;
    memcpy(buf, first_str, len1 * sizeof(WCHAR));
    memcpy(buf + len1, second_str, len2 * sizeof(WCHAR));
    return write_raw_file(ini_path, buf, (DWORD)((len1 + len2) * sizeof(WCHAR)));
}

static int sha1_bytes(const Z_CryptoApi *capi, const BYTE *data, DWORD len, BYTE out20[20]) {
    Z_HCRYPTPROV prov = 0u;
    Z_HCRYPTHASH hash = 0u;
    int ok = 0;

    if (!capi->acquire(&prov, NULL, NULL, Z_PROV_RSA_FULL, Z_CRYPT_VERIFYCONTEXT)) {
        return 0;
    }
    if (!capi->create_hash(prov, Z_CALG_SHA1, 0u, 0u, &hash)) {
        capi->release(prov, 0u);
        return 0;
    }
    if (capi->hash_data(hash, data, len, 0u)) {
        DWORD hash_size = 0u;
        DWORD cb_size = (DWORD)sizeof(hash_size);
        if (capi->get_param(hash, Z_HP_HASHSIZE, (BYTE *)&hash_size, &cb_size, 0u) &&
            cb_size == (DWORD)sizeof(hash_size) &&
            hash_size == 20u) {
            DWORD out_len = 20u;
            if (capi->get_param(hash, Z_HP_HASHVAL, out20, &out_len, 0u) && out_len == 20u) {
                ok = 1;
            }
        }
    }
    capi->destroy_hash(hash);
    capi->release(prov, 0u);
    return ok;
}

// Computes the 8-char lowercase hex parent directory name matching mscorwks.dll
// RVA 0x27f048 (VA 0x6427f5af048):
//   1. Join base (without trailing backslash) and app as "<base>\\<app>".
//   2. Concatenate codebaseURL directly ("%ws%ws").
//   3. Lowercase ASCII A-Z in-place across the concatenated string.
//   4. SHA-1 over UTF-16LE bytes including the trailing UTF-16 NUL.
//   5. Format first 4 SHA-1 bytes as 8 lowercase hex characters.
static int compute_parent_hash(
    const Z_CryptoApi *capi,
    LPCWSTR base,
    LPCWSTR app,
    LPCWSTR codebase,
    WCHAR out_hex[9]
) {
    WCHAR combined[1024];
    if (!join_path(combined, 1024u, base, app)) return 0;
    if (!append_wstr(combined, 1024u, codebase)) return 0;

    size_t len = wcslen(combined);
    for (size_t i = 0u; i < len; i++) {
        if (combined[i] >= L'A' && combined[i] <= L'Z') {
            combined[i] = (WCHAR)(combined[i] + (L'a' - L'A'));
        }
    }

    BYTE digest[20];
    memset(digest, 0, sizeof(digest));
    if (!sha1_bytes(capi, (const BYTE *)combined, (DWORD)((len + 1u) * sizeof(WCHAR)), digest)) {
        return 0;
    }
    bytes_to_lower_hex_w(digest, 4u, out_hex);
    return is_lower_hex8(out_hex);
}

static int make_dl3_tree(
    LPCWSTR base,
    LPCWSTR app,
    WCHAR app_dir[Z_PATH_CAP],
    WCHAR asm_dir[Z_PATH_CAP],
    WCHAR dl3_dir[Z_PATH_CAP]
) {
    if (!ensure_dir(base)) return 0;
    if (!join_path(app_dir, Z_PATH_CAP, base, app) || !ensure_dir(app_dir)) return 0;
    if (!join_path(asm_dir, Z_PATH_CAP, app_dir, L"assembly") || !ensure_dir(asm_dir)) return 0;
    if (!join_path(dl3_dir, Z_PATH_CAP, asm_dir, L"dl3") || !ensure_dir(dl3_dir)) return 0;
    return 1;
}

typedef struct {
    WCHAR app_dir[Z_PATH_CAP];
    WCHAR asm_dir[Z_PATH_CAP];
    WCHAR dl3_dir[Z_PATH_CAP];
    WCHAR parent_dir[Z_PATH_CAP];
    WCHAR leaf_dir[Z_PATH_CAP];
    WCHAR ini_path[Z_PATH_CAP];
    WCHAR payload_path[Z_PATH_CAP];
} Z_ShadowEntry;

static int create_shadow_entry(
    LPCWSTR base,
    LPCWSTR app,
    LPCWSTR parent_name,
    LPCWSTR leaf_name,
    LPCWSTR info_str,
    LPCWSTR codebase_url,
    LPCWSTR payload_name,
    Z_ShadowEntry *out
) {
    memset(out, 0, sizeof(*out));
    if (!make_dl3_tree(base, app, out->app_dir, out->asm_dir, out->dl3_dir)) return 0;
    if (!join_path(out->parent_dir, Z_PATH_CAP, out->dl3_dir, parent_name) ||
        !ensure_dir(out->parent_dir)) {
        return 0;
    }
    if (!join_path(out->leaf_dir, Z_PATH_CAP, out->parent_dir, leaf_name) ||
        !ensure_dir(out->leaf_dir)) {
        return 0;
    }
    if (!join_path(out->ini_path, Z_PATH_CAP, out->leaf_dir, Z_INI_NAME)) return 0;
    if (!join_path(out->payload_path, Z_PATH_CAP, out->leaf_dir, payload_name)) return 0;

    if (info_str != NULL && codebase_url != NULL) {
        if (!write_assembly_info_pair(out->ini_path, info_str, codebase_url)) return 0;
    }
    if (!write_ascii_file(out->payload_path, "shadow-payload-v1\n")) return 0;
    return 1;
}

// Recursively cleans up ONLY paths strictly contained within unique_root.
static int is_within_root(LPCWSTR unique_root, LPCWSTR candidate) {
    size_t rlen = wcslen(unique_root);
    if (rlen == 0u) return 0;
    if (wcsncmp(candidate, unique_root, rlen) != 0) return 0;
    return candidate[rlen] == L'\0' || candidate[rlen] == L'\\';
}

static int cleanup_subtree(LPCWSTR unique_root, LPCWSTR dir, int depth) {
    if (depth > 16 || !is_within_root(unique_root, dir)) return 0;
    DWORD root_attr = GetFileAttributesW(dir);
    if (root_attr == INVALID_FILE_ATTRIBUTES) return 1;
    if ((root_attr & FILE_ATTRIBUTE_REPARSE_POINT) != 0u) return 0;
    if ((root_attr & FILE_ATTRIBUTE_DIRECTORY) == 0u) {
        if ((root_attr & FILE_ATTRIBUTE_READONLY) != 0u) {
            SetFileAttributesW(dir, FILE_ATTRIBUTE_NORMAL);
        }
        return DeleteFileW(dir) ? 1 : 0;
    }

    WCHAR pattern[Z_PATH_CAP];
    if (!join_path(pattern, Z_PATH_CAP, dir, L"*")) return 0;

    WIN32_FIND_DATAW fd;
    HANDLE h = FindFirstFileW(pattern, &fd);
    int ok = 1;
    if (h != INVALID_HANDLE_VALUE) {
        do {
            if (wcscmp(fd.cFileName, L".") == 0 || wcscmp(fd.cFileName, L"..") == 0) {
                continue;
            }
            WCHAR child[Z_PATH_CAP];
            if (!join_path(child, Z_PATH_CAP, dir, fd.cFileName) ||
                !is_within_root(unique_root, child)) {
                ok = 0;
                break;
            }
            if ((fd.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0u) {
                ok = 0;
                break;
            }
            if ((fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0u) {
                if (!cleanup_subtree(unique_root, child, depth + 1)) {
                    ok = 0;
                }
            } else {
                if ((fd.dwFileAttributes & FILE_ATTRIBUTE_READONLY) != 0u) {
                    SetFileAttributesW(child, FILE_ATTRIBUTE_NORMAL);
                }
                if (!DeleteFileW(child)) {
                    ok = 0;
                }
            }
        } while (FindNextFileW(h, &fd));
        FindClose(h);
    }

    if ((root_attr & FILE_ATTRIBUTE_READONLY) != 0u) {
        SetFileAttributesW(dir, FILE_ATTRIBUTE_NORMAL);
    }
    if (!RemoveDirectoryW(dir)) {
        ok = 0;
    }
    return ok;
}

int main(void) {
    CHECK(sizeof(void *) == 8u && sizeof(HRESULT) == 4u && sizeof(WCHAR) == 2u);
    CHECK(S_OK == (HRESULT)0x00000000L);
    CHECK(S_FALSE == (HRESULT)0x00000001L);
    CHECK(E_INVALIDARG == (HRESULT)0x80070057L);

    HMODULE mscorwks = LoadLibraryW(L"mscorwks.dll");
    HMODULE advapi32 = LoadLibraryW(L"advapi32.dll");
    CHECK(mscorwks != NULL && advapi32 != NULL);

    PFN_DeleteShadowCache pDeleteShadowCache =
        (PFN_DeleteShadowCache)(void *)GetProcAddress(mscorwks, "DeleteShadowCache");
    CHECK(pDeleteShadowCache != NULL);

    Z_CryptoApi capi;
    capi.acquire      = (PFN_CryptAcquireContextW)(void *)GetProcAddress(advapi32, "CryptAcquireContextW");
    capi.release      = (PFN_CryptReleaseContext)(void *)GetProcAddress(advapi32, "CryptReleaseContext");
    capi.create_hash  = (PFN_CryptCreateHash)(void *)GetProcAddress(advapi32, "CryptCreateHash");
    capi.hash_data    = (PFN_CryptHashData)(void *)GetProcAddress(advapi32, "CryptHashData");
    capi.get_param    = (PFN_CryptGetHashParam)(void *)GetProcAddress(advapi32, "CryptGetHashParam");
    capi.destroy_hash = (PFN_CryptDestroyHash)(void *)GetProcAddress(advapi32, "CryptDestroyHash");
    CHECK(capi.acquire && capi.release && capi.create_hash &&
          capi.hash_data && capi.get_param && capi.destroy_hash);

    // Self-check guest CryptoAPI SHA-1 against FIPS 180-4 "abc" vector.
    {
        static const BYTE kAbc[3] = { 'a', 'b', 'c' };
        static const BYTE kExpected[4] = { 0xA9u, 0x99u, 0x3Eu, 0x36u };
        BYTE digest[20];
        memset(digest, 0, sizeof(digest));
        CHECK(sha1_bytes(&capi, kAbc, 3u, digest));
        CHECK(memcmp(digest, kExpected, 4u) == 0);
    }

    // Create a unique private subtree under GetTempPathW.
    WCHAR temp_dir[Z_PATH_CAP];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0u && tlen < 160u);
    while (tlen > 0u && (temp_dir[tlen - 1u] == L'\\' || temp_dir[tlen - 1u] == L'/')) {
        temp_dir[--tlen] = L'\0';
    }
    CHECK(tlen > 0u && dir_exists(temp_dir));

    WCHAR root[Z_PATH_CAP];
    WCHAR pid_str[16];
    WCHAR salt_str[16];
    u32_to_dec_w(GetCurrentProcessId(), pid_str);
    DWORD tick_base = GetTickCount() & 0xFFFFu;
    int root_created = 0;
    for (DWORD attempt = 0u; attempt < 64u; attempt++) {
        WCHAR leaf[64];
        u32_to_dec_w((tick_base + attempt) & 0xFFFFu, salt_str);
        CHECK(copy_wstr(leaf, 64u, L"zs562_"));
        CHECK(append_wstr(leaf, 64u, pid_str));
        CHECK(append_wstr(leaf, 64u, L"_"));
        CHECK(append_wstr(leaf, 64u, salt_str));
        CHECK(join_path(root, Z_PATH_CAP, temp_dir, leaf));
        if (CreateDirectoryW(root, NULL)) {
            root_created = 1;
            break;
        }
        CHECK(GetLastError() == ERROR_ALREADY_EXISTS);
    }
    CHECK(root_created && dir_exists(root));

    // -------------------------------------------------------------------------
    // 1. Null and empty arguments -> E_INVALIDARG (0x80070057).
    // -------------------------------------------------------------------------
    CHECK(pDeleteShadowCache(NULL, L"AppA") == E_INVALIDARG);
    CHECK(pDeleteShadowCache(root, NULL) == E_INVALIDARG);
    CHECK(pDeleteShadowCache(NULL, NULL) == E_INVALIDARG);
    CHECK(pDeleteShadowCache(L"", L"AppA") == E_INVALIDARG);
    CHECK(pDeleteShadowCache(root, L"") == E_INVALIDARG);
    CHECK(pDeleteShadowCache(L"", L"") == E_INVALIDARG);

    // -------------------------------------------------------------------------
    // 2. Missing paths and malformed entries -> S_OK, completely untouched.
    // -------------------------------------------------------------------------
    {
        // 2a. Missing base directory.
        WCHAR base_missing[Z_PATH_CAP];
        CHECK(join_path(base_missing, Z_PATH_CAP, root, L"no_base"));
        CHECK(!path_exists(base_missing));
        CHECK(pDeleteShadowCache(base_missing, L"AppMissing") == S_OK);
        CHECK(!path_exists(base_missing));

        // 2b. Existing base, missing app directory.
        WCHAR base_miss_app[Z_PATH_CAP];
        WCHAR app_absent[Z_PATH_CAP];
        CHECK(join_path(base_miss_app, Z_PATH_CAP, root, L"b_miss"));
        CHECK(ensure_dir(base_miss_app));
        CHECK(join_path(app_absent, Z_PATH_CAP, base_miss_app, L"NoSuchApp"));
        CHECK(pDeleteShadowCache(base_miss_app, L"NoSuchApp") == S_OK);
        CHECK(dir_exists(base_miss_app) && !path_exists(app_absent));

        // 2c. Existing base\app without assembly\dl3; marker file untouched.
        WCHAR app_empty[Z_PATH_CAP];
        WCHAR empty_keep[Z_PATH_CAP];
        CHECK(join_path(app_empty, Z_PATH_CAP, base_miss_app, L"AppEmpty"));
        CHECK(ensure_dir(app_empty));
        CHECK(join_path(empty_keep, Z_PATH_CAP, app_empty, L"keep.txt"));
        CHECK(write_ascii_file(empty_keep, "untouched\n"));
        CHECK(pDeleteShadowCache(base_miss_app, L"AppEmpty") == S_OK);
        CHECK(file_exists(empty_keep));

        // 2d. Malformed entries inside base\app\assembly\dl3.
        WCHAR base_mal[Z_PATH_CAP];
        WCHAR mal_app_dir[Z_PATH_CAP];
        WCHAR mal_asm_dir[Z_PATH_CAP];
        WCHAR mal_dl3_dir[Z_PATH_CAP];
        CHECK(join_path(base_mal, Z_PATH_CAP, root, L"b_mal"));
        CHECK(make_dl3_tree(base_mal, L"AppMal", mal_app_dir, mal_asm_dir, mal_dl3_dir));

        WCHAR stray_file[Z_PATH_CAP];
        CHECK(join_path(stray_file, Z_PATH_CAP, mal_dl3_dir, L"stray.txt"));
        CHECK(write_ascii_file(stray_file, "stray\n"));

        // Case i: 0-byte __AssemblyInfo__.ini.
        Z_ShadowEntry mal_empty_ini;
        CHECK(create_shadow_entry(
            base_mal, L"AppMal", L"11223344", Z_LEAF_NAME,
            NULL, NULL, Z_SAMPLE_DLL, &mal_empty_ini));
        CHECK(write_raw_file(mal_empty_ini.ini_path, "", 0u));

        // Case ii: Single-string __AssemblyInfo__.ini (missing codebase URL).
        Z_ShadowEntry mal_one_str;
        CHECK(create_shadow_entry(
            base_mal, L"AppMal", L"22334455", Z_LEAF_NAME,
            NULL, NULL, Z_SAMPLE_DLL, &mal_one_str));
        CHECK(write_raw_file(
            mal_one_str.ini_path,
            Z_SAMPLE_INFO,
            (DWORD)((wcslen(Z_SAMPLE_INFO) + 1u) * sizeof(WCHAR))));

        // Case iii: Missing __AssemblyInfo__.ini altogether.
        Z_ShadowEntry mal_no_ini;
        CHECK(create_shadow_entry(
            base_mal, L"AppMal", L"33445566", Z_LEAF_NAME,
            NULL, NULL, Z_SAMPLE_DLL, &mal_no_ini));
        CHECK(!file_exists(mal_no_ini.ini_path));

        // Case iv: Malformed leaf directory name (not <8hex>_<8hex>).
        Z_ShadowEntry mal_bad_leaf;
        CHECK(create_shadow_entry(
            base_mal, L"AppMal", L"44556677", L"bad_leaf_dir",
            Z_SAMPLE_INFO, Z_SAMPLE_CODEBASE, Z_SAMPLE_DLL, &mal_bad_leaf));

        // Case v: Valid __AssemblyInfo__.ini, missing Sample.dll/Sample.exe.
        WCHAR p5[Z_PATH_CAP], l5[Z_PATH_CAP], i5[Z_PATH_CAP];
        CHECK(join_path(p5, Z_PATH_CAP, mal_dl3_dir, L"55667788") && ensure_dir(p5));
        CHECK(join_path(l5, Z_PATH_CAP, p5, Z_LEAF_NAME) && ensure_dir(l5));
        CHECK(join_path(i5, Z_PATH_CAP, l5, Z_INI_NAME));
        CHECK(write_assembly_info_pair(i5, Z_SAMPLE_INFO, Z_SAMPLE_CODEBASE));

        CHECK(pDeleteShadowCache(base_mal, L"AppMal") == S_OK);

        CHECK(file_exists(stray_file));
        CHECK(file_exists(mal_empty_ini.ini_path) && file_exists(mal_empty_ini.payload_path));
        CHECK(file_exists(mal_one_str.ini_path) && file_exists(mal_one_str.payload_path));
        CHECK(file_exists(mal_no_ini.payload_path));
        CHECK(file_exists(mal_bad_leaf.ini_path) && file_exists(mal_bad_leaf.payload_path));
        CHECK(file_exists(i5));
    }

    // -------------------------------------------------------------------------
    // 3. Matched entry removed & siblings preserved.
    // -------------------------------------------------------------------------
    {
        WCHAR base_ok[Z_PATH_CAP];
        CHECK(join_path(base_ok, Z_PATH_CAP, root, L"b_Ok"));

        // Primary matched entry under mixed-case base\AppMatch.
        WCHAR parent_match[9];
        CHECK(compute_parent_hash(&capi, base_ok, L"AppMatch", Z_SAMPLE_CODEBASE, parent_match));
        Z_ShadowEntry ent_match;
        CHECK(create_shadow_entry(
            base_ok, L"AppMatch", parent_match, Z_LEAF_NAME,
            Z_SAMPLE_INFO, Z_SAMPLE_CODEBASE, Z_SAMPLE_DLL, &ent_match));

        // Sibling files outside dl3 and inside dl3 of AppMatch.
        WCHAR app_keep[Z_PATH_CAP];
        WCHAR asm_keep[Z_PATH_CAP];
        WCHAR dl3_keep[Z_PATH_CAP];
        CHECK(join_path(app_keep, Z_PATH_CAP, ent_match.app_dir, L"app_keep.txt"));
        CHECK(join_path(asm_keep, Z_PATH_CAP, ent_match.asm_dir, L"asm_keep.txt"));
        CHECK(join_path(dl3_keep, Z_PATH_CAP, ent_match.dl3_dir, L"dl3_keep.txt"));
        CHECK(write_ascii_file(app_keep, "app-sibling\n"));
        CHECK(write_ascii_file(asm_keep, "asm-sibling\n"));
        CHECK(write_ascii_file(dl3_keep, "dl3-sibling\n"));

        // Sibling app under the same base with its own valid shadow entry.
        WCHAR parent_other[9];
        CHECK(compute_parent_hash(&capi, base_ok, L"AppOther", Z_SAMPLE_CODEBASE, parent_other));
        Z_ShadowEntry ent_other;
        CHECK(create_shadow_entry(
            base_ok, L"AppOther", parent_other, Z_LEAF_NAME,
            Z_SAMPLE_INFO, Z_SAMPLE_CODEBASE, Z_SAMPLE_DLL, &ent_other));

        CHECK(pDeleteShadowCache(base_ok, L"AppMatch") == S_OK);

        // Matched entry and its now-empty <parent> are removed.
        CHECK(!file_exists(ent_match.payload_path));
        CHECK(!file_exists(ent_match.ini_path));
        CHECK(!dir_exists(ent_match.leaf_dir));
        CHECK(!dir_exists(ent_match.parent_dir));

        // AppMatch container dirs and all siblings are preserved.
        CHECK(dir_exists(ent_match.dl3_dir));
        CHECK(file_exists(app_keep));
        CHECK(file_exists(asm_keep));
        CHECK(file_exists(dl3_keep));

        // Sibling app's shadow cache entry is completely untouched.
        CHECK(file_exists(ent_other.ini_path));
        CHECK(file_exists(ent_other.payload_path));

        // Idempotent second call on now-empty AppMatch cache -> S_OK.
        CHECK(pDeleteShadowCache(base_ok, L"AppMatch") == S_OK);
        CHECK(file_exists(dl3_keep));
        CHECK(file_exists(ent_other.payload_path));

        // Sibling file inside <parent> itself: matched leaf removed, <parent> & sibling preserved.
        WCHAR parent_sib[9];
        CHECK(compute_parent_hash(&capi, base_ok, L"AppSib", Z_SAMPLE_CODEBASE, parent_sib));
        Z_ShadowEntry ent_sib;
        CHECK(create_shadow_entry(
            base_ok, L"AppSib", parent_sib, Z_LEAF_NAME,
            Z_SAMPLE_INFO, Z_SAMPLE_CODEBASE, Z_SAMPLE_DLL, &ent_sib));
        WCHAR parent_keep[Z_PATH_CAP];
        CHECK(join_path(parent_keep, Z_PATH_CAP, ent_sib.parent_dir, L"parent_keep.txt"));
        CHECK(write_ascii_file(parent_keep, "parent-sibling\n"));

        CHECK(pDeleteShadowCache(base_ok, L"AppSib") == S_OK);
        CHECK(!file_exists(ent_sib.payload_path));
        CHECK(!file_exists(ent_sib.ini_path));
        CHECK(!dir_exists(ent_sib.leaf_dir));
        CHECK(dir_exists(ent_sib.parent_dir));
        CHECK(file_exists(parent_keep));

        // Trailing backslash on base is normalized by GetAppCacheDirectory (PathRemoveBackslashW).
        WCHAR base_trail[Z_PATH_CAP];
        WCHAR base_trail_slash[Z_PATH_CAP];
        CHECK(join_path(base_trail, Z_PATH_CAP, root, L"b_Trail"));
        CHECK(copy_wstr(base_trail_slash, Z_PATH_CAP, base_trail));
        CHECK(append_wstr(base_trail_slash, Z_PATH_CAP, L"\\"));

        WCHAR parent_trail[9];
        CHECK(compute_parent_hash(&capi, base_trail, L"AppTrail", Z_SAMPLE_CODEBASE, parent_trail));
        Z_ShadowEntry ent_trail;
        CHECK(create_shadow_entry(
            base_trail, L"AppTrail", parent_trail, Z_LEAF_NAME,
            Z_SAMPLE_INFO, Z_SAMPLE_CODEBASE, Z_SAMPLE_DLL, &ent_trail));

        CHECK(pDeleteShadowCache(base_trail_slash, L"AppTrail") == S_OK);
        CHECK(!file_exists(ent_trail.payload_path));
        CHECK(!file_exists(ent_trail.ini_path));
        CHECK(!dir_exists(ent_trail.leaf_dir));
        CHECK(!dir_exists(ent_trail.parent_dir));
    }

    // -------------------------------------------------------------------------
    // 4. Locked payload -> S_FALSE (unlocked sibling still removed), then retry -> S_OK.
    // -------------------------------------------------------------------------
    {
        WCHAR base_lock[Z_PATH_CAP];
        CHECK(join_path(base_lock, Z_PATH_CAP, root, L"b_Lock"));

        WCHAR parent_locked[9];
        CHECK(compute_parent_hash(&capi, base_lock, L"AppLock", Z_SAMPLE_CODEBASE, parent_locked));
        Z_ShadowEntry ent_locked;
        CHECK(create_shadow_entry(
            base_lock, L"AppLock", parent_locked, Z_LEAF_NAME,
            Z_SAMPLE_INFO, Z_SAMPLE_CODEBASE, Z_SAMPLE_DLL, &ent_locked));

        // Second unlocked matched entry in the same app should still be deleted on pass 1.
        static const WCHAR kFreeInfo[] = L"FreeMod,1.2.3.4,,";
        static const WCHAR kFreeCodebase[] = L"file:///C:/example/FreeMod.dll";
        WCHAR parent_free[9];
        CHECK(compute_parent_hash(&capi, base_lock, L"AppLock", kFreeCodebase, parent_free));
        CHECK(wcscmp(parent_locked, parent_free) != 0);
        Z_ShadowEntry ent_free;
        CHECK(create_shadow_entry(
            base_lock, L"AppLock", parent_free, Z_LEAF_NAME,
            kFreeInfo, kFreeCodebase, L"FreeMod.dll", &ent_free));

        // Hold Sample.dll open without FILE_SHARE_DELETE -> DeleteFileW returns ERROR_SHARING_VIOLATION.
        HANDLE h_lock = CreateFileW(
            ent_locked.payload_path,
            GENERIC_READ,
            FILE_SHARE_READ,
            NULL,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            NULL);
        CHECK(h_lock != INVALID_HANDLE_VALUE);

        HRESULT hr_locked = pDeleteShadowCache(base_lock, L"AppLock");
        CHECK(hr_locked == S_FALSE);

        // Locked entry survived; unlocked sibling entry was removed.
        CHECK(file_exists(ent_locked.payload_path));
        CHECK(file_exists(ent_locked.ini_path));
        CHECK(!file_exists(ent_free.payload_path));
        CHECK(!file_exists(ent_free.ini_path));
        CHECK(!dir_exists(ent_free.leaf_dir));

        CHECK(CloseHandle(h_lock));

        // Retry after releasing lock -> S_OK and locked entry removed.
        HRESULT hr_retry = pDeleteShadowCache(base_lock, L"AppLock");
        CHECK(hr_retry == S_OK);
        CHECK(!file_exists(ent_locked.payload_path));
        CHECK(!file_exists(ent_locked.ini_path));
        CHECK(!dir_exists(ent_locked.leaf_dir));
        CHECK(!dir_exists(ent_locked.parent_dir));
    }

    // -------------------------------------------------------------------------
    // 5. Wrong parent hash -> S_FALSE, entry untouched.
    // -------------------------------------------------------------------------
    {
        WCHAR base_wrong[Z_PATH_CAP];
        CHECK(join_path(base_wrong, Z_PATH_CAP, root, L"b_Wrong"));

        WCHAR expected_parent[9];
        WCHAR wrong_parent[9];
        CHECK(compute_parent_hash(&capi, base_wrong, L"AppWrong", Z_SAMPLE_CODEBASE, expected_parent));
        CHECK(copy_wstr(wrong_parent, 9u, expected_parent));
        wrong_parent[0] = (expected_parent[0] == L'0') ? L'1' : L'0';
        CHECK(is_lower_hex8(wrong_parent) && wcscmp(wrong_parent, expected_parent) != 0);

        Z_ShadowEntry ent_wrong;
        CHECK(create_shadow_entry(
            base_wrong, L"AppWrong", wrong_parent, Z_LEAF_NAME,
            Z_SAMPLE_INFO, Z_SAMPLE_CODEBASE, Z_SAMPLE_DLL, &ent_wrong));

        CHECK(pDeleteShadowCache(base_wrong, L"AppWrong") == S_FALSE);
        CHECK(file_exists(ent_wrong.ini_path));
        CHECK(file_exists(ent_wrong.payload_path));
        CHECK(dir_exists(ent_wrong.leaf_dir));
        CHECK(dir_exists(ent_wrong.parent_dir));
    }

    // -------------------------------------------------------------------------
    // 6. Clean up strictly inside our unique test subtree only.
    // -------------------------------------------------------------------------
    CHECK(cleanup_subtree(root, root, 0));
    CHECK(!path_exists(root));
    CHECK(dir_exists(temp_dir));

    FreeLibrary(advapi32);
    FreeLibrary(mscorwks);

    puts("PASS zero_shadow562");
    return 0;
}
