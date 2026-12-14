// Dynamic Win64 guest test for verified guest-local crypt32.dll retail exports
// (Wine 12 exception batch 50):
//   CryptLoadSip
//   I_CryptGetDefaultCryptProvForEncrypt
//   I_CryptInsertLruEntry
//   I_CryptReleaseLruEntry
// (exercised end-to-end with companion LRU cache exports I_CryptCreateLruCache,
// I_CryptCreateLruEntry, I_CryptFindLruEntry, I_CryptFindLruEntryData,
// I_CryptFlushLruCache, I_CryptFreeLruCache).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define G_ERROR_INVALID_HANDLE     6u
#define G_ERROR_INVALID_PARAMETER  87u
#define G_TRUST_E_SUBJECT_UNKNOWN  0x800B0003u

#define G_CALG_DES       0x00006601u
#define G_CALG_RC2       0x00006602u
#define G_CALG_3DES      0x00006603u
#define G_CALG_3DES_112  0x00006609u
#define G_CALG_AES_128   0x0000660Eu
#define G_CALG_AES_256   0x00006610u
#define G_CALG_RC4       0x00006801u
#define G_CALG_RSA_KEYX  0x0000A400u
#define G_CALG_DH_SF     0x0000AA01u
#define G_CALG_DH_EPHEM  0x0000AA02u

#define G_PROV_RSA_FULL  1u
#define G_PROV_DSS_DH    13u
#define G_PROV_RSA_AES   24u

#define G_PP_NAME        4u
#define G_PP_CONTAINER   6u
#define G_PP_PROVTYPE    16u

#define G_LRU_NO_SERIALIZE        0x00000001u
#define G_LRU_NO_COPY_IDENTIFIER  0x00000002u
#define G_LRU_NO_ON_REMOVAL_FLAG  0x00000004u

typedef struct {
    DWORD Data1;
    WORD  Data2;
    WORD  Data3;
    BYTE  Data4[8];
} G_GUID;

typedef BOOL (WINAPI *fn_SipGet)(const void *, DWORD *, DWORD, DWORD *, BYTE *);

typedef struct {
    DWORD  cbSize;
    HANDLE hSIP;
    fn_SipGet pfGet;
    void  *pfPut;
    void  *pfCreate;
    void  *pfVerify;
    void  *pfRemove;
} G_SIP_DISPATCH_INFO;

typedef struct {
    DWORD cbData;
    DWORD _pad;
    BYTE *pbData;
} G_DATA_BLOB;

typedef DWORD (WINAPI *fn_LruHash)(const G_DATA_BLOB *pIdentifier);
typedef void  (WINAPI *fn_LruFree)(void *pvData);
typedef void  (WINAPI *fn_LruOnRemoval)(void *pvData, void *pvRemovalContext);

typedef struct {
    DWORD          dwFlags;
    DWORD          _pad;
    fn_LruFree     pfnFree;
    fn_LruHash     pfnHash;
    fn_LruOnRemoval pfnOnRemoval;
    DWORD          cBuckets;
    DWORD          cMaxEntries;
} G_CRYPT_LRU_CACHE_PARA;

_Static_assert(sizeof(G_GUID) == 16, "GUID 16");
_Static_assert(sizeof(G_SIP_DISPATCH_INFO) == 56, "SIP_DISPATCH_INFO 56");
_Static_assert(sizeof(G_DATA_BLOB) == 16, "CRYPT_DATA_BLOB 16");
_Static_assert(sizeof(G_CRYPT_LRU_CACHE_PARA) == 40, "CRYPT_LRU_CACHE_PARA 40");

typedef BOOL   (WINAPI *fn_CryptLoadSip)(const void *, DWORD, void *);
typedef BOOL   (WINAPI *fn_CryptSIPLoad)(const void *, DWORD, void *);
typedef size_t (WINAPI *fn_I_CryptGetDefaultCryptProvForEncrypt)(DWORD, DWORD, DWORD);

typedef BOOL   (WINAPI *fn_I_CryptCreateLruCache)(const void *, void *);
typedef BOOL   (WINAPI *fn_I_CryptCreateLruEntry)(HANDLE, const void *, void *, void *);
typedef void   (WINAPI *fn_I_CryptInsertLruEntry)(HANDLE, void *);
typedef void   (WINAPI *fn_I_CryptReleaseLruEntry)(HANDLE);
typedef HANDLE (WINAPI *fn_I_CryptFindLruEntry)(HANDLE, const void *);
typedef void  *(WINAPI *fn_I_CryptFindLruEntryData)(HANDLE, const void *, void *);
typedef DWORD  (WINAPI *fn_I_CryptFlushLruCache)(HANDLE, DWORD, void *);
typedef HANDLE (WINAPI *fn_I_CryptFreeLruCache)(HANDLE, DWORD, void *);

typedef BOOL (WINAPI *fn_CryptGetProvParam)(size_t, DWORD, BYTE *, DWORD *, DWORD);
typedef BOOL (WINAPI *fn_CryptGenKey)(size_t, DWORD, DWORD, size_t *);
typedef BOOL (WINAPI *fn_CryptEncrypt)(size_t, size_t, BOOL, DWORD, BYTE *, DWORD *, DWORD);
typedef BOOL (WINAPI *fn_CryptDecrypt)(size_t, size_t, BOOL, DWORD, BYTE *, DWORD *);
typedef BOOL (WINAPI *fn_CryptDestroyKey)(size_t);
typedef BOOL (WINAPI *fn_CryptContextAddRef)(size_t, const DWORD *, DWORD);
typedef BOOL (WINAPI *fn_CryptReleaseContext)(size_t, DWORD);

typedef struct {
    DWORD  kind; /* 1 = remove, 2 = free, 3 = reenter_remove */
    size_t data;
    size_t ctx;
} Event;

static Event g_events[32];
static DWORD g_event_count = 0;
static fn_I_CryptFindLruEntry g_find_fn = NULL;
static fn_I_CryptReleaseLruEntry g_release_fn = NULL;
static HANDLE g_reenter_cache = NULL;

static void reset_events(void) {
    g_event_count = 0;
    memset(g_events, 0, sizeof(g_events));
}

static void push_event(DWORD kind, size_t data, size_t ctx) {
    if (g_event_count < 32u) {
        g_events[g_event_count].kind = kind;
        g_events[g_event_count].data = data;
        g_events[g_event_count].ctx = ctx;
        g_event_count++;
    }
}

static DWORD WINAPI guest_lru_hash(const G_DATA_BLOB *blob) {
    DWORD cb = 0;
    const BYTE *pb = NULL;
    memcpy(&cb, &blob->cbData, sizeof(cb));
    memcpy(&pb, &blob->pbData, sizeof(pb));
    DWORD h = 2166136261u;
    for (DWORD i = 0; i < cb; i++) {
        h ^= (DWORD)pb[i];
        h *= 16777619u;
    }
    return h;
}

static void WINAPI guest_lru_free(void *pvData) {
    push_event(2u, (size_t)pvData, 0u);
}

static void WINAPI guest_lru_on_removal(void *pvData, void *pvRemovalContext) {
    push_event(1u, (size_t)pvData, (size_t)pvRemovalContext);
}

static void WINAPI guest_lru_reentrant_removal(void *pvData, void *pvRemovalContext) {
    push_event(3u, (size_t)pvData, (size_t)pvRemovalContext);
    if (g_reenter_cache && pvRemovalContext == (void *)g_reenter_cache && g_find_fn && g_release_fn) {
        static const BYTE probe[] = "reentrant-probe";
        G_DATA_BLOB b;
        b.cbData = (DWORD)(sizeof(probe) - 1u);
        b._pad = 0;
        b.pbData = (BYTE *)probe;
        HANDLE h = g_find_fn(g_reenter_cache, &b);
        if (h) {
            g_release_fn(h);
        }
    }
}

static int test_crypt_load_sip(HMODULE c32) {
    GET(c32, fn_CryptLoadSip, CryptLoadSip);
    GET(c32, fn_CryptSIPLoad, CryptSIPLoad);

    const G_GUID builtins[3] = {
        { 0xC689AAB8u, 0x8E78u, 0x11D0u, { 0x8Cu, 0x47u, 0x00u, 0xC0u, 0x4Fu, 0xC2u, 0x95u, 0xEEu } },
        { 0xC689AABAu, 0x8E78u, 0x11D0u, { 0x8Cu, 0x47u, 0x00u, 0xC0u, 0x4Fu, 0xC2u, 0x95u, 0xEEu } },
        { 0xDE351A43u, 0x8E59u, 0x11D0u, { 0x8Cu, 0x47u, 0x00u, 0xC0u, 0x4Fu, 0xC2u, 0x95u, 0xEEu } },
    };

    for (DWORD i = 0; i < 3u; i++) {
        BYTE guid_raw[18];
        memset(guid_raw, 0x5Au, sizeof(guid_raw));
        memcpy(guid_raw + 1, &builtins[i], sizeof(G_GUID));

        BYTE disp_raw[58];
        memset(disp_raw, 0xA5u, sizeof(disp_raw));
        DWORD sz = 56u;
        memcpy(disp_raw + 1, &sz, 4u);

        CHECK(pCryptLoadSip(guid_raw + 1, 0u, disp_raw + 1) == TRUE);
        CHECK(disp_raw[0] == 0xA5u && disp_raw[57] == 0xA5u);

        G_SIP_DISPATCH_INFO loaded, reference;
        memcpy(&loaded, disp_raw + 1, sizeof(loaded));
        CHECK(loaded.cbSize == 56u);
        CHECK(loaded.hSIP == NULL);
        CHECK(loaded.pfGet && loaded.pfPut && loaded.pfCreate && loaded.pfVerify && loaded.pfRemove);

        memset(&reference, 0, sizeof(reference));
        reference.cbSize = 56u;
        CHECK(pCryptSIPLoad(&builtins[i], 0u, &reference) == TRUE);
        CHECK(memcmp((const BYTE *)&loaded + 8, (const BYTE *)&reference + 8, 48u) == 0);

        /* Exercise returned dispatch pointer directly from guest x64 code. */
        DWORD enc = 0u, cb = 0u;
        SetLastError(0u);
        CHECK(loaded.pfGet(NULL, &enc, 0u, &cb, NULL) == FALSE);
        CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    }

    /* cbSize == 0 is accepted and preserved. */
    G_SIP_DISPATCH_INFO zero_sz;
    memset(&zero_sz, 0x33, sizeof(zero_sz));
    zero_sz.cbSize = 0u;
    CHECK(pCryptLoadSip(&builtins[0], 0u, &zero_sz) == TRUE);
    CHECK(zero_sz.cbSize == 0u && zero_sz.hSIP == NULL && zero_sz.pfGet != NULL);

    /* Unknown GUID leaves dispatch table untouched and sets TRUST_E_SUBJECT_FORM_UNKNOWN. */
    G_GUID unknown = builtins[0];
    unknown.Data1 ^= 0x55AA1234u;
    G_SIP_DISPATCH_INFO saved = zero_sz;
    SetLastError(0u);
    CHECK(pCryptLoadSip(&unknown, 0u, &zero_sz) == FALSE);
    CHECK(GetLastError() == G_TRUST_E_SUBJECT_UNKNOWN);
    CHECK(memcmp(&zero_sz, &saved, sizeof(saved)) == 0);

    /* Invalid flags, undersized cbSize, NULL and unmapped pointers fail cleanly. */
    SetLastError(0u);
    CHECK(pCryptLoadSip(&builtins[0], 1u, &zero_sz) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(pCryptLoadSip(NULL, 0u, &zero_sz) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(pCryptLoadSip(&builtins[0], 0u, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(pCryptLoadSip((const void *)(uintptr_t)0x1u, 0u, &zero_sz) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    zero_sz.cbSize = 55u;
    CHECK(pCryptLoadSip(&builtins[0], 0u, &zero_sz) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    return 0;
}

static int test_default_crypt_prov_for_encrypt(HMODULE c32, HMODULE adv) {
    GET(c32, fn_I_CryptGetDefaultCryptProvForEncrypt, I_CryptGetDefaultCryptProvForEncrypt);
    GET(adv, fn_CryptGetProvParam, CryptGetProvParam);
    GET(adv, fn_CryptGenKey, CryptGenKey);
    GET(adv, fn_CryptEncrypt, CryptEncrypt);
    GET(adv, fn_CryptDecrypt, CryptDecrypt);
    GET(adv, fn_CryptDestroyKey, CryptDestroyKey);
    GET(adv, fn_CryptContextAddRef, CryptContextAddRef);
    GET(adv, fn_CryptReleaseContext, CryptReleaseContext);

    typedef struct {
        DWORD       aiPubKey;
        DWORD       aiEncrypt;
        DWORD       dwBitLen;
        DWORD       wantType;
        const char *wantName;
    } Case;

    const Case cases[] = {
        { G_CALG_RSA_KEYX, G_CALG_AES_256, 256u, G_PROV_RSA_AES,  "Microsoft Enhanced RSA and AES Cryptographic Provider" },
        { G_CALG_RSA_KEYX, G_CALG_AES_128,   0u, G_PROV_RSA_AES,  "Microsoft Enhanced RSA and AES Cryptographic Provider" },
        { G_CALG_RSA_KEYX, G_CALG_3DES,    168u, G_PROV_RSA_AES,  "Microsoft Enhanced RSA and AES Cryptographic Provider" },
        { G_CALG_RSA_KEYX, G_CALG_RC2,       0u, G_PROV_RSA_AES,  "Microsoft Enhanced RSA and AES Cryptographic Provider" },
        { 0u,              0u,               0u, G_PROV_RSA_AES,  "Microsoft Enhanced RSA and AES Cryptographic Provider" },
        { G_CALG_RSA_KEYX, G_CALG_RC2,      32u, G_PROV_RSA_FULL, "Microsoft Base Cryptographic Provider v1.0" },
        { G_CALG_RSA_KEYX, G_CALG_RC4,     256u, G_PROV_RSA_FULL, "Microsoft Enhanced Cryptographic Provider v1.0" },
        { G_CALG_RSA_KEYX, G_CALG_3DES,    192u, G_PROV_RSA_FULL, "Microsoft Enhanced Cryptographic Provider v1.0" },
        { G_CALG_RSA_KEYX, G_CALG_3DES_112, 128u, G_PROV_RSA_FULL, "Microsoft Enhanced Cryptographic Provider v1.0" },
        { G_CALG_RSA_KEYX, G_CALG_DES,      64u, G_PROV_RSA_FULL, "Microsoft Enhanced Cryptographic Provider v1.0" },
        { G_CALG_DH_SF,    G_CALG_3DES,      0u, G_PROV_DSS_DH,   "Microsoft Enhanced DSS and Diffie-Hellman Cryptographic Provider" },
        { G_CALG_DH_EPHEM, G_CALG_DES,      56u, G_PROV_DSS_DH,   "Microsoft Enhanced DSS and Diffie-Hellman Cryptographic Provider" },
    };

    for (DWORD i = 0; i < (DWORD)(sizeof(cases) / sizeof(cases[0])); i++) {
        SetLastError(0x4242u);
        size_t h = pI_CryptGetDefaultCryptProvForEncrypt(
            cases[i].aiPubKey, cases[i].aiEncrypt, cases[i].dwBitLen);
        CHECK(h != 0u);
        CHECK(GetLastError() == 0x4242u);

        BYTE buf[128];
        DWORD len = sizeof(buf);
        CHECK(pCryptGetProvParam(h, G_PP_NAME, buf, &len, 0u) == TRUE);
        CHECK(len == (DWORD)strlen(cases[i].wantName) + 1u);
        CHECK(memcmp(buf, cases[i].wantName, len) == 0);

        len = sizeof(buf);
        CHECK(pCryptGetProvParam(h, G_PP_CONTAINER, buf, &len, 0u) == TRUE);
        CHECK(len == 1u && buf[0] == 0u);

        DWORD ptype = 0u;
        len = sizeof(ptype);
        CHECK(pCryptGetProvParam(h, G_PP_PROVTYPE, (BYTE *)&ptype, &len, 0u) == TRUE);
        CHECK(len == 4u && ptype == cases[i].wantType);

        /* Genuine symmetric encrypt/decrypt round-trip on the acquired CSP. */
        DWORD sym = cases[i].aiEncrypt ? cases[i].aiEncrypt : G_CALG_AES_128;
        size_t key = 0u;
        CHECK(pCryptGenKey(h, sym, 0u, &key) == TRUE && key != 0u);
        static const char plain[] = "guest encrypt round-trip 50";
        BYTE work[64];
        DWORD work_len = (DWORD)(sizeof(plain) - 1u);
        memcpy(work, plain, work_len);
        CHECK(pCryptEncrypt(key, 0u, TRUE, 0u, work, &work_len, sizeof(work)) == TRUE);
        CHECK(memcmp(work, plain, sizeof(plain) - 1u) != 0);
        CHECK(pCryptDecrypt(key, 0u, TRUE, 0u, work, &work_len) == TRUE);
        CHECK(work_len == (DWORD)(sizeof(plain) - 1u));
        CHECK(memcmp(work, plain, work_len) == 0);
        CHECK(pCryptDestroyKey(key) == TRUE);

        CHECK(pCryptContextAddRef(h, NULL, 0u) == TRUE);
        CHECK(pCryptReleaseContext(h, 0u) == TRUE);
        CHECK(pCryptReleaseContext(h, 0u) == TRUE);
        CHECK(pCryptReleaseContext(h, 0u) == FALSE);
    }
    return 0;
}

static int test_lru_cache_lifecycle(HMODULE c32) {
    GET(c32, fn_I_CryptCreateLruCache, I_CryptCreateLruCache);
    GET(c32, fn_I_CryptCreateLruEntry, I_CryptCreateLruEntry);
    GET(c32, fn_I_CryptInsertLruEntry, I_CryptInsertLruEntry);
    GET(c32, fn_I_CryptReleaseLruEntry, I_CryptReleaseLruEntry);
    GET(c32, fn_I_CryptFindLruEntry, I_CryptFindLruEntry);
    GET(c32, fn_I_CryptFindLruEntryData, I_CryptFindLruEntryData);
    GET(c32, fn_I_CryptFlushLruCache, I_CryptFlushLruCache);
    GET(c32, fn_I_CryptFreeLruCache, I_CryptFreeLruCache);

    g_find_fn = pI_CryptFindLruEntry;
    g_release_fn = pI_CryptReleaseLruEntry;

    /* 1. Reject non-executable callback slots, zero buckets, and unknown flags. */
    BYTE non_exec_slot[16];
    memset(non_exec_slot, 0xC3, sizeof(non_exec_slot));
    G_CRYPT_LRU_CACHE_PARA bad_para;
    memset(&bad_para, 0, sizeof(bad_para));
    bad_para.pfnHash = (fn_LruHash)(void *)non_exec_slot;
    bad_para.cBuckets = 4u;
    HANDLE bad_cache = (HANDLE)(uintptr_t)0x1234u;
    SetLastError(0u);
    CHECK(pI_CryptCreateLruCache(&bad_para, &bad_cache) == FALSE);
    CHECK(bad_cache == NULL && GetLastError() == G_ERROR_INVALID_PARAMETER);

    bad_para.pfnHash = guest_lru_hash;
    bad_para.pfnFree = (fn_LruFree)(void *)non_exec_slot;
    CHECK(pI_CryptCreateLruCache(&bad_para, &bad_cache) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    bad_para.pfnFree = NULL;
    bad_para.pfnOnRemoval = (fn_LruOnRemoval)(void *)non_exec_slot;
    CHECK(pI_CryptCreateLruCache(&bad_para, &bad_cache) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    bad_para.pfnOnRemoval = NULL;
    bad_para.cBuckets = 0u;
    CHECK(pI_CryptCreateLruCache(&bad_para, &bad_cache) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    bad_para.cBuckets = 4u;
    bad_para.dwFlags = 0x8000u;
    CHECK(pI_CryptCreateLruCache(&bad_para, &bad_cache) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* 2. Unaligned para + phCache + blob + phEntry; copied-identifier & cMaxEntries=2 eviction. */
    G_CRYPT_LRU_CACHE_PARA para;
    memset(&para, 0, sizeof(para));
    para.dwFlags = 0u;
    para.pfnFree = guest_lru_free;
    para.pfnHash = guest_lru_hash;
    para.pfnOnRemoval = guest_lru_on_removal;
    para.cBuckets = 7u;
    para.cMaxEntries = 2u;

    BYTE para_raw[sizeof(G_CRYPT_LRU_CACHE_PARA) + 2];
    memset(para_raw, 0x33, sizeof(para_raw));
    memcpy(para_raw + 1, &para, sizeof(para));

    BYTE cache_raw[sizeof(HANDLE) + 2];
    memset(cache_raw, 0x77, sizeof(cache_raw));
    CHECK(pI_CryptCreateLruCache(para_raw + 1, cache_raw + 1) == TRUE);
    CHECK(cache_raw[0] == 0x77u && cache_raw[sizeof(HANDLE) + 1] == 0x77u);
    HANDLE cache = NULL;
    memcpy(&cache, cache_raw + 1, sizeof(cache));
    CHECK(cache != NULL);

    /* Uninserted entry release invokes pfnFree once and preserves LastError. */
    reset_events();
    BYTE k0[] = "orphan";
    G_DATA_BLOB b0 = { 6u, 0u, k0 };
    HANDLE e0 = NULL;
    CHECK(pI_CryptCreateLruEntry(cache, &b0, (void *)(uintptr_t)0x1001u, &e0) == TRUE && e0 != NULL);
    SetLastError(0x1357u);
    pI_CryptReleaseLruEntry(e0);
    CHECK(GetLastError() == 0x1357u);
    CHECK(g_event_count == 1u && g_events[0].kind == 2u && g_events[0].data == 0x1001u);
    /* Second release fails cleanly without double-free. */
    pI_CryptReleaseLruEntry(e0);
    CHECK(GetLastError() == G_ERROR_INVALID_HANDLE);
    CHECK(g_event_count == 1u);

    /* Entry 1 ("alpha") via unaligned blob & phEntry; mutate buffer after create. */
    reset_events();
    BYTE k1[] = "alpha";
    G_DATA_BLOB b1 = { 5u, 0u, k1 };
    BYTE b1_raw[sizeof(G_DATA_BLOB) + 2];
    memset(b1_raw, 0x44, sizeof(b1_raw));
    memcpy(b1_raw + 1, &b1, sizeof(b1));
    BYTE e1_raw[sizeof(HANDLE) + 2];
    memset(e1_raw, 0x88, sizeof(e1_raw));
    CHECK(pI_CryptCreateLruEntry(cache, b1_raw + 1, (void *)(uintptr_t)0x2001u, e1_raw + 1) == TRUE);
    CHECK(e1_raw[0] == 0x88u && e1_raw[sizeof(HANDLE) + 1] == 0x88u);
    HANDLE e1 = NULL;
    memcpy(&e1, e1_raw + 1, sizeof(e1));
    CHECK(e1 != NULL);
    memcpy(k1, "XXXXX", 5u);

    pI_CryptInsertLruEntry(e1, NULL);
    /* Double-insert is rejected without corrupting cache or refcounts. */
    SetLastError(0u);
    pI_CryptInsertLruEntry(e1, NULL);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    pI_CryptReleaseLruEntry(e1); /* drop caller ref; cache retains ref */
    CHECK(g_event_count == 0u);

    /* Entry 2 ("beta!") inserted and caller ref released. */
    BYTE k2[] = "beta!";
    G_DATA_BLOB b2 = { 5u, 0u, k2 };
    HANDLE e2 = NULL;
    CHECK(pI_CryptCreateLruEntry(cache, &b2, (void *)(uintptr_t)0x2002u, &e2) == TRUE && e2 != NULL);
    pI_CryptInsertLruEntry(e2, NULL);
    pI_CryptReleaseLruEntry(e2);

    /* Touch entry 1 ("alpha") via I_CryptFindLruEntryData -> entry 2 becomes least recently used. */
    BYTE alpha_lit[] = "alpha";
    G_DATA_BLOB b1_find = { 5u, 0u, alpha_lit };
    BYTE fe1_raw[sizeof(HANDLE) + 2];
    memset(fe1_raw, 0x99, sizeof(fe1_raw));
    void *found_data = pI_CryptFindLruEntryData(cache, &b1_find, fe1_raw + 1);
    CHECK(fe1_raw[0] == 0x99u && fe1_raw[sizeof(HANDLE) + 1] == 0x99u);
    HANDLE fe1 = NULL;
    memcpy(&fe1, fe1_raw + 1, sizeof(fe1));
    CHECK(found_data == (void *)(uintptr_t)0x2001u && fe1 == e1);
    pI_CryptReleaseLruEntry(fe1);

    /* Entry 3 ("gamma") forces eviction of entry 2 (0x2002) with pvRemovalContext 0xCAFE. */
    BYTE k3[] = "gamma";
    G_DATA_BLOB b3 = { 5u, 0u, k3 };
    HANDLE e3 = NULL;
    CHECK(pI_CryptCreateLruEntry(cache, &b3, (void *)(uintptr_t)0x2003u, &e3) == TRUE && e3 != NULL);
    pI_CryptInsertLruEntry(e3, (void *)(uintptr_t)0xCAFEu);
    CHECK(g_event_count == 2u);
    CHECK(g_events[0].kind == 1u && g_events[0].data == 0x2002u && g_events[0].ctx == 0xCAFEu);
    CHECK(g_events[1].kind == 2u && g_events[1].data == 0x2002u);

    /* Verify entry 2 is evicted (FindLruEntryData miss clears *phEntry and preserves LastError). */
    CHECK(pI_CryptFindLruEntry(cache, &b2) == NULL);
    HANDLE miss_entry = (HANDLE)(uintptr_t)0x9999u;
    SetLastError(0x7654u);
    CHECK(pI_CryptFindLruEntryData(cache, &b2, &miss_entry) == NULL);
    CHECK(miss_entry == NULL && GetLastError() == 0x7654u);
    HANDLE f1 = pI_CryptFindLruEntry(cache, &b1_find);
    CHECK(f1 == e1);
    pI_CryptReleaseLruEntry(f1);

    /* Hold caller ref on e3 across I_CryptFreeLruCache(cache, 0, ...):
       dwFlags == 0 passes NULL removal context; e3's pfnFree waits for I_CryptReleaseLruEntry(e3). */
    reset_events();
    CHECK(pI_CryptFreeLruCache(cache, 0u, (void *)(uintptr_t)0xBEEFu) == cache);
    int saw_r1 = 0, saw_f1 = 0, saw_r3 = 0, saw_f3 = 0;
    for (DWORD i = 0; i < g_event_count; i++) {
        if (g_events[i].kind == 1u && g_events[i].data == 0x2001u && g_events[i].ctx == 0u) saw_r1++;
        if (g_events[i].kind == 2u && g_events[i].data == 0x2001u) saw_f1++;
        if (g_events[i].kind == 1u && g_events[i].data == 0x2003u && g_events[i].ctx == 0u) saw_r3++;
        if (g_events[i].kind == 2u && g_events[i].data == 0x2003u) saw_f3++;
    }
    CHECK(saw_r1 == 1 && saw_f1 == 1 && saw_r3 == 1 && saw_f3 == 0);

    /* Orphaned e3 cannot be re-inserted into freed cache; final release fires pfnFree. */
    SetLastError(0u);
    pI_CryptInsertLruEntry(e3, NULL);
    CHECK(GetLastError() == G_ERROR_INVALID_HANDLE);
    reset_events();
    pI_CryptReleaseLruEntry(e3);
    CHECK(g_event_count == 1u && g_events[0].kind == 2u && g_events[0].data == 0x2003u);

    /* 3. NO_COPY_IDENTIFIER + reentrant pfnOnRemoval + NO_ON_REMOVAL_FLAG (0x4) + Free(dwFlags=1). */
    reset_events();
    G_CRYPT_LRU_CACHE_PARA rpara;
    memset(&rpara, 0, sizeof(rpara));
    rpara.dwFlags = G_LRU_NO_SERIALIZE | G_LRU_NO_COPY_IDENTIFIER;
    rpara.pfnFree = guest_lru_free;
    rpara.pfnHash = guest_lru_hash;
    rpara.pfnOnRemoval = guest_lru_reentrant_removal;
    rpara.cBuckets = 5u;
    rpara.cMaxEntries = 0u;

    HANDLE rcache = NULL;
    CHECK(pI_CryptCreateLruCache(&rpara, &rcache) == TRUE && rcache != NULL);
    g_reenter_cache = rcache;
    static BYTE rk[] = "borrowed-entry";
    G_DATA_BLOB rb = { 14u, 0u, rk };
    HANDLE re1 = NULL;
    CHECK(pI_CryptCreateLruEntry(rcache, &rb, (void *)(uintptr_t)0x3001u, &re1) == TRUE);
    pI_CryptInsertLruEntry(re1, NULL);
    pI_CryptReleaseLruEntry(re1);
    CHECK(pI_CryptFlushLruCache(rcache, 0u, rcache) == 0u);
    CHECK(g_event_count == 2u);
    CHECK(g_events[0].kind == 3u && g_events[0].data == 0x3001u && g_events[0].ctx == (size_t)rcache);
    CHECK(g_events[1].kind == 2u && g_events[1].data == 0x3001u);

    /* Flush with NO_ON_REMOVAL_FLAG (0x4) skips pfnOnRemoval but still invokes pfnFree. */
    reset_events();
    HANDLE re2 = NULL;
    CHECK(pI_CryptCreateLruEntry(rcache, &rb, (void *)(uintptr_t)0x3002u, &re2) == TRUE);
    pI_CryptInsertLruEntry(re2, NULL);
    pI_CryptReleaseLruEntry(re2);
    CHECK(pI_CryptFlushLruCache(rcache, G_LRU_NO_ON_REMOVAL_FLAG, (void *)(uintptr_t)0x9999u) == 0u);
    CHECK(g_event_count == 1u && g_events[0].kind == 2u && g_events[0].data == 0x3002u);

    /* Free with dwFlags = 1 forwards caller's pvRemovalContext. */
    reset_events();
    HANDLE re3 = NULL;
    CHECK(pI_CryptCreateLruEntry(rcache, &rb, (void *)(uintptr_t)0x3003u, &re3) == TRUE);
    pI_CryptInsertLruEntry(re3, NULL);
    pI_CryptReleaseLruEntry(re3);
    CHECK(pI_CryptFreeLruCache(rcache, 1u, (void *)(uintptr_t)0x5566u) == rcache);
    CHECK(g_event_count == 2u);
    CHECK(g_events[0].kind == 3u && g_events[0].data == 0x3003u && g_events[0].ctx == 0x5566u);
    CHECK(g_events[1].kind == 2u && g_events[1].data == 0x3003u);

    /* Null handle no-ops. */
    pI_CryptReleaseLruEntry(NULL);
    CHECK(pI_CryptFreeLruCache(NULL, 0u, NULL) == NULL);

    /* 4. Dynamic executable-slot revocation (W^X clean): revoke execute before release. */
    BYTE *exec_page = (BYTE *)VirtualAlloc(NULL, 4096u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(exec_page != NULL);
    exec_page[0] = 0xC3u; /* ret */
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(exec_page, 4096u, PAGE_EXECUTE_READ, &old_prot) == TRUE);

    G_CRYPT_LRU_CACHE_PARA vpara;
    memset(&vpara, 0, sizeof(vpara));
    vpara.pfnFree = (fn_LruFree)(void *)exec_page;
    vpara.pfnHash = guest_lru_hash;
    vpara.cBuckets = 3u;
    HANDLE vcache = NULL;
    CHECK(pI_CryptCreateLruCache(&vpara, &vcache) == TRUE && vcache != NULL);
    HANDLE ve = NULL;
    CHECK(pI_CryptCreateLruEntry(vcache, &rb, (void *)(uintptr_t)0x4001u, &ve) == TRUE && ve != NULL);

    /* Revoke execute permission and write int3 before release: must NOT jump to revoked slot. */
    CHECK(VirtualProtect(exec_page, 4096u, PAGE_READWRITE, &old_prot) == TRUE);
    exec_page[0] = 0xCCu;
    pI_CryptReleaseLruEntry(ve);
    CHECK(pI_CryptFreeLruCache(vcache, 0u, NULL) == vcache);
    CHECK(VirtualFree(exec_page, 0u, MEM_RELEASE) == TRUE);
    return 0;
}

int main(void) {
    HMODULE c32 = LoadLibraryW(L"crypt32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(c32 && adv);

    if (test_crypt_load_sip(c32) != 0) return 1;
    if (test_default_crypt_prov_for_encrypt(c32, adv) != 0) return 1;
    if (test_lru_cache_lifecycle(c32) != 0) return 1;

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(c32));
    puts("PASS zero_crypt32_50");
    return 0;
}
