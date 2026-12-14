// Dynamic Win64 guest test for verified guest-local cryptnet.dll retail exports:
//   I_CryptNetGetHostNameFromUrl
//   I_CryptNetEnumUrlCacheEntry
// Cross-checks URL hostname extraction (positive schemes, leading spaces, exact
// capacity boundaries, unaligned buffers, invalid/unmapped pointers), guest URL
// cache enumeration (0x70/0x48/0x18 metadata headers, unaligned pEnumPara,
// prefix filtering, dwFlags 0x1/0x2/0x4, corrupt/empty/subdir skipping, early
// stop LastError preservation, reentrant callbacks), and withheld stub presence.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define G_E_POINTER                0x80004003u
#define G_E_FAIL                   0x80004005u
#define G_E_INVALIDARG             0x80070057u
#define G_ERROR_FILE_NOT_FOUND     2u
#define G_ERROR_NO_MORE_FILES      18u
#define G_ERROR_INVALID_PARAMETER  87u

#define G_ENUM_COUNT_ONLY_FLAG     0x00000001u
#define G_ENUM_FIND_DATA_FLAG      0x00000002u
#define G_ENUM_SYSTEM_DIR_FLAG     0x00000004u

typedef struct {
    DWORD   cbSize;
    LPCWSTR pwszCacheDir;
    LPCWSTR pwszHashPrefix;
} G_CRYPTNET_URL_CACHE_ENUM_PARA;

typedef struct {
    DWORD    cbSize;
    DWORD    dwObjectType;
    DWORD    dwError;
    DWORD    dwReserved;
    uint64_t ThisUpdateTime;
    uint64_t NextUpdateTime;
    uint64_t PublishTime;
} G_CRYPTNET_URL_CACHE_PRE_FETCH_INFO;

typedef struct {
    DWORD    cbSize;
    DWORD    dwExemptSeconds;
    uint64_t ExpireTime;
} G_CRYPTNET_URL_CACHE_FLUSH_INFO;

typedef struct {
    DWORD    cbSize;
    WORD     wResponseType;
    WORD     wResponseFlags;
    uint64_t LastModifiedTime;
    DWORD    dwMaxAge;
    DWORD    _pad0;
    LPCWSTR  pwszETag;
    DWORD    dwProxyId;
    DWORD    _pad1;
} G_CRYPTNET_URL_CACHE_RESPONSE_INFO;

typedef struct {
    DWORD                                      cbSize;
    DWORD                                      dwMagic;
    uint64_t                                   LastSyncTime;
    DWORD                                      cBlob;
    DWORD                                      _pad0;
    const DWORD                               *pcbBlob;
    LPCWSTR                                    pwszUrl;
    LPCWSTR                                    pwszMetaDataFileName;
    LPCWSTR                                    pwszContentFileName;
    const G_CRYPTNET_URL_CACHE_PRE_FETCH_INFO *pPreFetchInfo;
    const G_CRYPTNET_URL_CACHE_FLUSH_INFO     *pFlushInfo;
    const G_CRYPTNET_URL_CACHE_RESPONSE_INFO  *pResponseInfo;
    LPCWSTR                                    pwszUrlHash;
} G_CRYPTNET_URL_CACHE_ENTRY;

typedef BOOL (WINAPI *fn_I_CryptNetGetHostNameFromUrl)(
    LPCWSTR pwszUrl,
    DWORD cchHostName,
    LPWSTR pwszHostName
);
typedef BOOL (WINAPI *fn_EnumCacheEntryCb)(
    const G_CRYPTNET_URL_CACHE_ENTRY *pEntry,
    DWORD dwReserved,
    LPVOID pvReserved,
    LPVOID pvArg
);
typedef BOOL (WINAPI *fn_I_CryptNetEnumUrlCacheEntry)(
    DWORD dwFlags,
    const void *pEnumPara,
    LPVOID pvArg,
    fn_EnumCacheEntryCb pfnEnum
);
typedef VOID (WINAPI *fn_CryptnetWlxLogoffEvent)(const void *pInfo);

static void put_u16(BYTE *buf, size_t off, WORD v) {
    buf[off + 0] = (BYTE)(v & 0xFFu);
    buf[off + 1] = (BYTE)((v >> 8) & 0xFFu);
}

static void put_u32(BYTE *buf, size_t off, DWORD v) {
    buf[off + 0] = (BYTE)(v & 0xFFu);
    buf[off + 1] = (BYTE)((v >> 8) & 0xFFu);
    buf[off + 2] = (BYTE)((v >> 16) & 0xFFu);
    buf[off + 3] = (BYTE)((v >> 24) & 0xFFu);
}

static void put_u64(BYTE *buf, size_t off, uint64_t v) {
    put_u32(buf, off, (DWORD)(v & 0xFFFFFFFFULL));
    put_u32(buf, off + 4, (DWORD)(v >> 32));
}

static void join_w(WCHAR *dst, LPCWSTR a, LPCWSTR b) {
    wcscpy(dst, a);
    wcscat(dst, b);
}

static BOOL write_raw_file(LPCWSTR path, const BYTE *data, DWORD len) {
    HANDLE h = CreateFileW(
        path,
        GENERIC_WRITE,
        0,
        NULL,
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    if (h == INVALID_HANDLE_VALUE) {
        return FALSE;
    }
    DWORD written = 0;
    BOOL ok = (len == 0) ? TRUE : (WriteFile(h, data, len, &written, NULL) && written == len);
    CloseHandle(h);
    return ok;
}

static BOOL write_meta_file(
    LPCWSTR path,
    DWORD hdr_size,
    DWORD dw_magic,
    uint64_t last_sync,
    DWORD c_blob,
    const DWORD *blobs,
    LPCWSTR url,
    DWORD pre_fetch_type,
    DWORD flush_exempt,
    uint64_t flush_expire,
    WORD resp_type,
    WORD resp_flags,
    uint64_t resp_last_mod,
    DWORD resp_max_age,
    DWORD resp_proxy_id,
    LPCWSTR etag
) {
    BYTE buf[1024];
    memset(buf, 0, sizeof(buf));
    DWORD cb_url = (DWORD)((wcslen(url) + 1) * sizeof(WCHAR));
    DWORD cb_etag = etag ? (DWORD)((wcslen(etag) + 1) * sizeof(WCHAR)) : 0u;

    put_u32(buf, 0x00, hdr_size);
    put_u32(buf, 0x04, dw_magic);
    put_u32(buf, 0x08, c_blob);
    put_u32(buf, 0x0c, cb_url);
    put_u64(buf, 0x10, last_sync);

    if (hdr_size >= 0x48u) {
        put_u32(buf, 0x18, 0x28u);
        put_u32(buf, 0x1c, pre_fetch_type);
        put_u32(buf, 0x40, 0x10u);
        put_u32(buf, 0x44, flush_exempt);
    }
    if (hdr_size >= 0x70u) {
        put_u64(buf, 0x48, flush_expire);
        put_u32(buf, 0x50, 0x20u);
        put_u16(buf, 0x54, resp_type);
        put_u16(buf, 0x56, resp_flags);
        put_u64(buf, 0x58, resp_last_mod);
        put_u32(buf, 0x60, resp_max_age);
        put_u32(buf, 0x64, cb_etag);
        put_u32(buf, 0x68, resp_proxy_id);
    }

    size_t pos = hdr_size;
    for (DWORD i = 0; i < c_blob; i++) {
        put_u32(buf, pos, blobs[i]);
        pos += 4;
    }
    memcpy(buf + pos, url, cb_url);
    pos += cb_url;
    if (etag && cb_etag > 0) {
        memcpy(buf + pos, etag, cb_etag);
        pos += cb_etag;
    }
    return write_raw_file(path, buf, (DWORD)pos);
}

typedef struct {
    fn_I_CryptNetGetHostNameFromUrl pGetHost;
    fn_I_CryptNetEnumUrlCacheEntry  pEnum;
    fn_CryptnetWlxLogoffEvent       pLogoff;
    LPCWSTR                         cache_dir;
    DWORD                           entry_count;
    DWORD                           count_only_hits;
    DWORD                           find_filter_hits;
    DWORD                           nested_hits;
    DWORD                           saw_entry1;
    DWORD                           saw_entry2;
    DWORD                           saw_entry3;
    DWORD                           stop_on_entry;
    DWORD                           stop_error;
    LPCWSTR                         skip_filename;
    BOOL                            do_reenter;
    BOOL                            bad_state;
} GuestEnumCtx;

static BOOL WINAPI nested_count_cb(
    const G_CRYPTNET_URL_CACHE_ENTRY *pEntry,
    DWORD dwReserved,
    LPVOID pvReserved,
    LPVOID pvArg
) {
    if (pEntry != NULL || dwReserved != 0 || pvReserved != NULL || pvArg == NULL) {
        return FALSE;
    }
    DWORD *hits = (DWORD *)pvArg;
    (*hits)++;
    return TRUE;
}

static BOOL WINAPI guest_enum_cb(
    const G_CRYPTNET_URL_CACHE_ENTRY *pEntry,
    DWORD dwReserved,
    LPVOID pvReserved,
    LPVOID pvArg
) {
    if (dwReserved != 0 || pvArg == NULL) {
        return FALSE;
    }
    GuestEnumCtx *ctx = (GuestEnumCtx *)pvArg;

    if (pEntry == NULL) {
        if (pvReserved != NULL) {
            const WIN32_FIND_DATAW *fd = (const WIN32_FIND_DATAW *)pvReserved;
            ctx->find_filter_hits++;
            if (ctx->skip_filename && wcscmp(fd->cFileName, ctx->skip_filename) == 0) {
                return FALSE;
            }
            return TRUE;
        }
        ctx->count_only_hits++;
        if (ctx->stop_on_entry && ctx->count_only_hits == ctx->stop_on_entry) {
            SetLastError(ctx->stop_error);
            return FALSE;
        }
        return TRUE;
    }

    if (pEntry->cbSize != 0x58u || pEntry->pwszUrl == NULL
        || pEntry->pwszMetaDataFileName == NULL || pEntry->pwszContentFileName == NULL) {
        ctx->bad_state = TRUE;
        return FALSE;
    }

    ctx->entry_count++;

    /* Cross-check URL hostname parsing reentrantly from inside the cache enum callback. */
    WCHAR host[128];
    if (!ctx->pGetHost(pEntry->pwszUrl, 128u, host)) {
        ctx->bad_state = TRUE;
        return FALSE;
    }

    if (wcscmp(pEntry->pwszUrl, L"https://pki.example.test/ca.crt") == 0) {
        if (wcscmp(host, L"pki.example.test") != 0
            || pEntry->dwMagic != 0x11223344u
            || pEntry->LastSyncTime != 133000000000000000ULL
            || pEntry->cBlob != 2u || pEntry->pcbBlob == NULL
            || pEntry->pcbBlob[0] != 512u || pEntry->pcbBlob[1] != 128u
            || pEntry->pPreFetchInfo == NULL
            || pEntry->pPreFetchInfo->cbSize != 0x28u
            || pEntry->pPreFetchInfo->dwObjectType != 1u
            || pEntry->pFlushInfo == NULL
            || pEntry->pFlushInfo->cbSize != 0x10u
            || pEntry->pFlushInfo->dwExemptSeconds != 3600u
            || pEntry->pFlushInfo->ExpireTime != 133000036000000000ULL
            || pEntry->pResponseInfo == NULL
            || pEntry->pResponseInfo->cbSize != 0x28u
            || pEntry->pResponseInfo->wResponseType != 1u
            || pEntry->pResponseInfo->wResponseFlags != 2u
            || pEntry->pResponseInfo->LastModifiedTime != 132999000000000000ULL
            || pEntry->pResponseInfo->dwMaxAge != 600u
            || pEntry->pResponseInfo->dwProxyId != 7u
            || pEntry->pResponseInfo->pwszETag == NULL
            || wcscmp(pEntry->pResponseInfo->pwszETag, L"\"etag-1\"") != 0
            || pEntry->pwszUrlHash != NULL) {
            ctx->bad_state = TRUE;
            return FALSE;
        }
        ctx->saw_entry1++;
    } else if (wcscmp(pEntry->pwszUrl, L"http://crl.example.test/r.crl") == 0) {
        if (wcscmp(host, L"crl.example.test") != 0
            || pEntry->dwMagic != 0x55667788u
            || pEntry->cBlob != 1u || pEntry->pcbBlob == NULL || pEntry->pcbBlob[0] != 256u
            || pEntry->pPreFetchInfo != NULL
            || pEntry->pFlushInfo != NULL
            || pEntry->pResponseInfo != NULL
            || pEntry->pwszUrlHash == NULL
            || wcscmp(pEntry->pwszUrlHash, L"_suffix1") != 0) {
            ctx->bad_state = TRUE;
            return FALSE;
        }
        ctx->saw_entry2++;
    } else if (wcscmp(pEntry->pwszUrl, L"http://ocsp.example.test/q") == 0) {
        if (wcscmp(host, L"ocsp.example.test") != 0
            || pEntry->dwMagic != 0x99AABBCCu
            || pEntry->cBlob != 1u || pEntry->pcbBlob == NULL || pEntry->pcbBlob[0] != 64u
            || pEntry->pPreFetchInfo != NULL
            || pEntry->pFlushInfo != NULL
            || pEntry->pResponseInfo != NULL
            || pEntry->pwszUrlHash != NULL) {
            ctx->bad_state = TRUE;
            return FALSE;
        }
        ctx->saw_entry3++;
    } else {
        ctx->bad_state = TRUE;
        return FALSE;
    }

    if (ctx->do_reenter && ctx->entry_count == 1u) {
        G_CRYPTNET_URL_CACHE_ENUM_PARA inner_para;
        inner_para.cbSize = sizeof(inner_para);
        inner_para.pwszCacheDir = ctx->cache_dir;
        inner_para.pwszHashPrefix = L"0123";
        DWORD hits = 0;
        if (!ctx->pEnum(G_ENUM_COUNT_ONLY_FLAG, &inner_para, &hits, nested_count_cb)) {
            ctx->bad_state = TRUE;
            return FALSE;
        }
        ctx->nested_hits = hits;

        if (ctx->pLogoff) {
            BYTE wlx[56];
            memset(wlx, 0, sizeof(wlx));
            put_u32(wlx, 0, 56u);
            ctx->pLogoff(wlx);
        }
    }

    if (ctx->stop_on_entry && ctx->entry_count == ctx->stop_on_entry) {
        SetLastError(ctx->stop_error);
        return FALSE;
    }
    return TRUE;
}

int main(void) {
    CHECK(sizeof(G_CRYPTNET_URL_CACHE_ENUM_PARA) == 24u);
    CHECK(sizeof(G_CRYPTNET_URL_CACHE_PRE_FETCH_INFO) == 0x28u);
    CHECK(sizeof(G_CRYPTNET_URL_CACHE_FLUSH_INFO) == 0x10u);
    CHECK(sizeof(G_CRYPTNET_URL_CACHE_RESPONSE_INFO) == 0x28u);
    CHECK(sizeof(G_CRYPTNET_URL_CACHE_ENTRY) == 0x58u);
    CHECK(sizeof(WIN32_FIND_DATAW) == 0x250u);

    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE cn = LoadLibraryW(L"cryptnet.dll");
    CHECK(k32 != NULL && cn != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(cn));

    GET(cn, fn_I_CryptNetGetHostNameFromUrl, I_CryptNetGetHostNameFromUrl);
    GET(cn, fn_I_CryptNetEnumUrlCacheEntry, I_CryptNetEnumUrlCacheEntry);
    fn_CryptnetWlxLogoffEvent pCryptnetWlxLogoffEvent =
        (fn_CryptnetWlxLogoffEvent)(void *)GetProcAddress(cn, "CryptnetWlxLogoffEvent");

    /* Withheld exceptions remain distinct export stubs (do not call). */
    const char *withheld_names[] = {
        "I_CryptNetGetUserDsStoreUrl",
        "I_CryptNetIsConnected",
    };
    for (size_t i = 0; i < sizeof(withheld_names) / sizeof(withheld_names[0]); i++) {
        FARPROC fp = GetProcAddress(cn, withheld_names[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pI_CryptNetGetHostNameFromUrl);
        CHECK((void *)fp != (void *)pI_CryptNetEnumUrlCacheEntry);
    }

    /* -------------------------------------------------------------------
       1. I_CryptNetGetHostNameFromUrl
       ------------------------------------------------------------------- */
    WCHAR host[128];

    SetLastError(0x1357u);
    CHECK(pI_CryptNetGetHostNameFromUrl(
        L"https://pki.example.com:8443/crl/root.crl?v=1", 128u, host) == TRUE);
    CHECK(GetLastError() == 0x1357u);
    CHECK(wcscmp(host, L"pki.example.com") == 0);

    CHECK(pI_CryptNetGetHostNameFromUrl(
        L"   HTTP://user:pass@crl.example.org/a.crl", 128u, host) == TRUE);
    CHECK(wcscmp(host, L"crl.example.org") == 0);

    CHECK(pI_CryptNetGetHostNameFromUrl(
        L"ftp://ftp.example.edu/pub/ca.crt", 128u, host) == TRUE);
    CHECK(wcscmp(host, L"ftp.example.edu") == 0);

    CHECK(pI_CryptNetGetHostNameFromUrl(
        L"file://filesrv/share/a.crl", 128u, host) == TRUE);
    CHECK(wcscmp(host, L"filesrv") == 0);

    host[0] = 0x1234;
    CHECK(pI_CryptNetGetHostNameFromUrl(L"file:///C:/local.crl", 2u, host) == TRUE);
    CHECK(host[0] == 0);

    /* Exact buffer boundary: host "ab.cd" (len 5) needs cchHostName >= 7 (cchOut = 6). */
    host[0] = 0x5555;
    SetLastError(0u);
    CHECK(pI_CryptNetGetHostNameFromUrl(L"http://ab.cd/x", 6u, host) == FALSE);
    CHECK(GetLastError() == G_E_POINTER);
    CHECK(host[0] == 0);

    CHECK(pI_CryptNetGetHostNameFromUrl(L"http://ab.cd/x", 7u, host) == TRUE);
    CHECK(wcscmp(host, L"ab.cd") == 0);

    /* cchHostName == 1 -> E_INVALIDARG with host[0] cleared. */
    host[0] = 0x7777;
    SetLastError(0u);
    CHECK(pI_CryptNetGetHostNameFromUrl(L"http://ab.cd/x", 1u, host) == FALSE);
    CHECK(GetLastError() == G_E_INVALIDARG);
    CHECK(host[0] == 0);

    /* cchHostName == 0 -> ERROR_INVALID_PARAMETER without touching host[0]. */
    host[0] = 0x8888;
    SetLastError(0u);
    CHECK(pI_CryptNetGetHostNameFromUrl(L"http://ab.cd/x", 0u, host) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(host[0] == 0x8888);

    /* Missing/unsupported schemes -> E_FAIL. */
    SetLastError(0u);
    CHECK(pI_CryptNetGetHostNameFromUrl(L"no-scheme", 32u, host) == FALSE);
    CHECK(GetLastError() == G_E_FAIL);
    SetLastError(0u);
    CHECK(pI_CryptNetGetHostNameFromUrl(L"mailto:user@example.com", 32u, host) == FALSE);
    CHECK(GetLastError() == G_E_FAIL);

    /* NULL / unmapped pointers rejected cleanly. */
    SetLastError(0u);
    CHECK(pI_CryptNetGetHostNameFromUrl(NULL, 16u, host) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    SetLastError(0u);
    CHECK(pI_CryptNetGetHostNameFromUrl(L"http://ab.cd/x", 16u, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    SetLastError(0u);
    CHECK(pI_CryptNetGetHostNameFromUrl((LPCWSTR)(uintptr_t)0x1000u, 16u, host) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* Unaligned input and output buffers at odd byte offset +1. */
    const WCHAR odd_url[] = L"  https://odd.example.io/path";
    BYTE raw_in[sizeof(odd_url) + 4];
    BYTE raw_out[128];
    memset(raw_in, 0xAA, sizeof(raw_in));
    memset(raw_out, 0xCC, sizeof(raw_out));
    memcpy(raw_in + 1, odd_url, sizeof(odd_url));
    CHECK(pI_CryptNetGetHostNameFromUrl(
        (LPCWSTR)(const void *)(raw_in + 1), 32u, (LPWSTR)(void *)(raw_out + 1)) == TRUE);
    WCHAR aligned_got[32];
    memcpy(aligned_got, raw_out + 1, sizeof(aligned_got));
    CHECK(wcscmp(aligned_got, L"odd.example.io") == 0);

    /* -------------------------------------------------------------------
       2. I_CryptNetEnumUrlCacheEntry
       ------------------------------------------------------------------- */
    /* Invalid arguments rejected cleanly. */
    SetLastError(0u);
    CHECK(pI_CryptNetEnumUrlCacheEntry(0u, NULL, NULL, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pI_CryptNetEnumUrlCacheEntry(
        0u, (const void *)(uintptr_t)0x1000u, NULL, guest_enum_cb) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* System dir flag with no explicit dir fails honestly without host access. */
    SetLastError(0u);
    CHECK(pI_CryptNetEnumUrlCacheEntry(
        G_ENUM_SYSTEM_DIR_FLAG, NULL, NULL, guest_enum_cb) == FALSE);
    CHECK(GetLastError() == G_ERROR_FILE_NOT_FOUND);

    /* Create guest-local cache directory under GetTempPathW. */
    WCHAR temp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 96);

    WCHAR cache_dir[MAX_PATH];
    WCHAR meta_dir[MAX_PATH];
    WCHAR content_dir[MAX_PATH];
    WCHAR sub_dir[MAX_PATH];
    WCHAR f1_path[MAX_PATH];
    WCHAR f2_path[MAX_PATH];
    WCHAR f3_path[MAX_PATH];
    WCHAR bad_path[MAX_PATH];
    WCHAR empty_path[MAX_PATH];

    join_w(cache_dir, temp_root, L"cn_retail_cache");
    join_w(meta_dir, cache_dir, L"\\MetaData");
    join_w(content_dir, cache_dir, L"\\Content");
    join_w(sub_dir, meta_dir, L"\\SUBDIR");

    CreateDirectoryW(cache_dir, NULL);
    CreateDirectoryW(meta_dir, NULL);
    CreateDirectoryW(content_dir, NULL);
    CreateDirectoryW(sub_dir, NULL);

    join_w(f1_path, meta_dir, L"\\0123456789ABCDEF0123456789ABCDEF");
    join_w(f2_path, meta_dir, L"\\AAAABBBBCCCCDDDDEEEEFFFF00001111_suffix1");
    join_w(f3_path, meta_dir, L"\\BBBB2222333344445555666677778888");
    join_w(bad_path, meta_dir, L"\\CORRUPT_META");
    join_w(empty_path, meta_dir, L"\\EMPTY_META");

    const DWORD blobs1[2] = { 512u, 128u };
    const DWORD blobs2[1] = { 256u };
    const DWORD blobs3[1] = { 64u };

    CHECK(write_meta_file(
        f1_path, 0x70u, 0x11223344u, 133000000000000000ULL, 2u, blobs1,
        L"https://pki.example.test/ca.crt",
        1u, 3600u, 133000036000000000ULL,
        1u, 2u, 132999000000000000ULL, 600u, 7u, L"\"etag-1\""));
    CHECK(write_meta_file(
        f2_path, 0x48u, 0x55667788u, 133000000000000001ULL, 1u, blobs2,
        L"http://crl.example.test/r.crl",
        0u, 0u, 0ULL, 0u, 0u, 0ULL, 0u, 0u, NULL));
    CHECK(write_meta_file(
        f3_path, 0x18u, 0x99AABBCCu, 133000000000000002ULL, 1u, blobs3,
        L"http://ocsp.example.test/q",
        0u, 0u, 0ULL, 0u, 0u, 0ULL, 0u, 0u, NULL));
    const BYTE corrupt_bytes[4] = { 0xDE, 0xAD, 0xBE, 0xEF };
    CHECK(write_raw_file(bad_path, corrupt_bytes, 4u));
    CHECK(write_raw_file(empty_path, NULL, 0u));

    /* Full enumeration using unaligned pEnumPara (+1 offset) + reentrant callback. */
    G_CRYPTNET_URL_CACHE_ENUM_PARA para;
    para.cbSize = sizeof(para);
    para.pwszCacheDir = cache_dir;
    para.pwszHashPrefix = NULL;
    BYTE raw_para[sizeof(para) + 4];
    memset(raw_para, 0xEE, sizeof(raw_para));
    memcpy(raw_para + 1, &para, sizeof(para));

    GuestEnumCtx ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.pGetHost = pI_CryptNetGetHostNameFromUrl;
    ctx.pEnum = pI_CryptNetEnumUrlCacheEntry;
    ctx.pLogoff = pCryptnetWlxLogoffEvent;
    ctx.cache_dir = cache_dir;
    ctx.do_reenter = TRUE;

    SetLastError(0u);
    CHECK(pI_CryptNetEnumUrlCacheEntry(0u, raw_para + 1, &ctx, guest_enum_cb) == TRUE);
    CHECK(GetLastError() == G_ERROR_NO_MORE_FILES);
    CHECK(!ctx.bad_state);
    CHECK(ctx.entry_count == 3u);
    CHECK(ctx.saw_entry1 == 1u && ctx.saw_entry2 == 1u && ctx.saw_entry3 == 1u);
    CHECK(ctx.nested_hits == 1u);

    /* Case-insensitive prefix filter matches only Entry 2. */
    para.pwszHashPrefix = L"aaaa";
    memset(&ctx, 0, sizeof(ctx));
    ctx.pGetHost = pI_CryptNetGetHostNameFromUrl;
    ctx.pEnum = pI_CryptNetEnumUrlCacheEntry;
    ctx.cache_dir = cache_dir;
    CHECK(pI_CryptNetEnumUrlCacheEntry(0u, &para, &ctx, guest_enum_cb) == TRUE);
    CHECK(GetLastError() == G_ERROR_NO_MORE_FILES);
    CHECK(!ctx.bad_state && ctx.entry_count == 1u && ctx.saw_entry2 == 1u);

    /* Non-matching prefix returns FALSE with ERROR_FILE_NOT_FOUND. */
    para.pwszHashPrefix = L"ZZZZ";
    SetLastError(0u);
    CHECK(pI_CryptNetEnumUrlCacheEntry(0u, &para, &ctx, guest_enum_cb) == FALSE);
    CHECK(GetLastError() == G_ERROR_FILE_NOT_FOUND);

    /* dwFlags = 0x1 (count-only): sees all 4 non-empty non-dir files. */
    para.pwszHashPrefix = NULL;
    memset(&ctx, 0, sizeof(ctx));
    CHECK(pI_CryptNetEnumUrlCacheEntry(
        G_ENUM_COUNT_ONLY_FLAG, &para, &ctx, guest_enum_cb) == TRUE);
    CHECK(GetLastError() == G_ERROR_NO_MORE_FILES);
    CHECK(ctx.count_only_hits == 4u && ctx.entry_count == 0u);

    /* dwFlags = 0x2 (WIN32_FIND_DATAW pre-filter): skip Entry 2, visit Entry 1 and Entry 3. */
    memset(&ctx, 0, sizeof(ctx));
    ctx.pGetHost = pI_CryptNetGetHostNameFromUrl;
    ctx.pEnum = pI_CryptNetEnumUrlCacheEntry;
    ctx.cache_dir = cache_dir;
    ctx.skip_filename = L"AAAABBBBCCCCDDDDEEEEFFFF00001111_suffix1";
    CHECK(pI_CryptNetEnumUrlCacheEntry(
        G_ENUM_FIND_DATA_FLAG, &para, &ctx, guest_enum_cb) == TRUE);
    CHECK(GetLastError() == G_ERROR_NO_MORE_FILES);
    CHECK(!ctx.bad_state);
    CHECK(ctx.find_filter_hits == 4u);
    CHECK(ctx.entry_count == 2u && ctx.saw_entry1 == 1u && ctx.saw_entry2 == 0u && ctx.saw_entry3 == 1u);

    /* Early stop in callback stops immediately and preserves callback LastError. */
    memset(&ctx, 0, sizeof(ctx));
    ctx.pGetHost = pI_CryptNetGetHostNameFromUrl;
    ctx.pEnum = pI_CryptNetEnumUrlCacheEntry;
    ctx.cache_dir = cache_dir;
    ctx.stop_on_entry = 1u;
    ctx.stop_error = 0x2468u;
    CHECK(pI_CryptNetEnumUrlCacheEntry(0u, &para, &ctx, guest_enum_cb) == FALSE);
    CHECK(GetLastError() == 0x2468u);
    CHECK(!ctx.bad_state && ctx.entry_count == 1u);

    /* Missing directory fails honestly with ERROR_FILE_NOT_FOUND. */
    WCHAR missing_dir[MAX_PATH];
    join_w(missing_dir, temp_root, L"cn_retail_missing_dir");
    para.pwszCacheDir = missing_dir;
    SetLastError(0u);
    CHECK(pI_CryptNetEnumUrlCacheEntry(0u, &para, &ctx, guest_enum_cb) == FALSE);
    CHECK(GetLastError() == G_ERROR_FILE_NOT_FOUND);

    /* Clean up guest temp files and directories. */
    DeleteFileW(f1_path);
    DeleteFileW(f2_path);
    DeleteFileW(f3_path);
    DeleteFileW(bad_path);
    DeleteFileW(empty_path);
    RemoveDirectoryW(sub_dir);
    RemoveDirectoryW(meta_dir);
    RemoveDirectoryW(content_dir);
    RemoveDirectoryW(cache_dir);

    CHECK(FreeLibrary(cn));
    puts("PASS zero_cryptnet_retail");
    return 0;
}
