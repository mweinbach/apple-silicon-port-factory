// Win64 guest test for ncrypt.dll protection descriptor and streaming APIs
// (ncryptprotect.h): NCryptCreateProtectionDescriptor, NCryptCloseProtectionDescriptor,
// NCryptGetProtectionDescriptorInfo, NCryptRegisterProtectionDescriptorName,
// NCryptQueryProtectionDescriptorName, NCryptProtectSecret, NCryptUnprotectSecret,
// NCryptStreamOpenToProtect, NCryptStreamOpenToUnprotect,
// NCryptStreamOpenToUnprotectEx, NCryptStreamUpdate, NCryptStreamClose.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

typedef LONG SECURITY_STATUS;
typedef void *G_NCRYPT_DESCRIPTOR_HANDLE;
typedef void *G_NCRYPT_STREAM_HANDLE;
typedef ULONG_PTR G_NCRYPT_PROV_HANDLE;

#define G_ERROR_SUCCESS                                ((SECURITY_STATUS)0x00000000L)
#define G_NTE_BAD_DATA                                 ((SECURITY_STATUS)0x80090005L)
#define G_NTE_BAD_FLAGS                                ((SECURITY_STATUS)0x80090009L)
#define G_NTE_BAD_KEY_STATE                            ((SECURITY_STATUS)0x8009000BL)
#define G_NTE_NO_MEMORY                                ((SECURITY_STATUS)0x8009000EL)
#define G_NTE_NOT_FOUND                                ((SECURITY_STATUS)0x80090011L)
#define G_NTE_INVALID_HANDLE                           ((SECURITY_STATUS)0x80090026L)
#define G_NTE_INVALID_PARAMETER                        ((SECURITY_STATUS)0x80090027L)
#define G_NTE_BUFFER_TOO_SMALL                         ((SECURITY_STATUS)0x80090028L)
#define G_NTE_NOT_SUPPORTED                            ((SECURITY_STATUS)0x80090029L)

#define G_NCRYPT_NAMED_DESCRIPTOR_FLAG                 0x00000001u
#define G_NCRYPT_UNPROTECT_NO_DECRYPT                  0x00000001u
#define G_NCRYPT_MACHINE_KEY_FLAG                      0x00000020u
#define G_NCRYPT_SILENT_FLAG                           0x00000040u
#define G_NCRYPT_PROTECTION_INFO_TYPE_DESCRIPTOR_STR   0x00000001u

typedef LPVOID (WINAPI *G_PFN_NCRYPT_ALLOC)(SIZE_T cbSize);
typedef VOID (WINAPI *G_PFN_NCRYPT_FREE)(LPVOID pv);

typedef struct {
    DWORD cbSize;
    G_PFN_NCRYPT_ALLOC pfnAlloc;
    G_PFN_NCRYPT_FREE pfnFree;
} G_NCRYPT_ALLOC_PARA;

typedef SECURITY_STATUS (WINAPI *G_PFNCryptStreamOutputCallback)(
    void *pvCallbackCtxt,
    const BYTE *pbData,
    SIZE_T cbData,
    BOOL fFinal
);

typedef SECURITY_STATUS (WINAPI *G_PFNCryptStreamOutputCallbackEx)(
    void *pvCallbackCtxt,
    const BYTE *pbData,
    SIZE_T cbData,
    G_NCRYPT_DESCRIPTOR_HANDLE hDescriptor,
    BOOL fFinal
);

typedef struct {
    G_PFNCryptStreamOutputCallback pfnStreamOutput;
    void *pvCallbackCtxt;
} G_NCRYPT_PROTECT_STREAM_INFO;

typedef struct {
    G_PFNCryptStreamOutputCallbackEx pfnStreamOutput;
    void *pvCallbackCtxt;
} G_NCRYPT_PROTECT_STREAM_INFO_EX;

_Static_assert(sizeof(G_NCRYPT_ALLOC_PARA) == 24, "Win64 NCRYPT_ALLOC_PARA size");
_Static_assert(offsetof(G_NCRYPT_ALLOC_PARA, cbSize) == 0, "cbSize offset");
_Static_assert(offsetof(G_NCRYPT_ALLOC_PARA, pfnAlloc) == 8, "pfnAlloc offset");
_Static_assert(offsetof(G_NCRYPT_ALLOC_PARA, pfnFree) == 16, "pfnFree offset");
_Static_assert(sizeof(G_NCRYPT_PROTECT_STREAM_INFO) == 16, "Win64 NCRYPT_PROTECT_STREAM_INFO size");
_Static_assert(offsetof(G_NCRYPT_PROTECT_STREAM_INFO, pfnStreamOutput) == 0, "pfnStreamOutput offset");
_Static_assert(offsetof(G_NCRYPT_PROTECT_STREAM_INFO, pvCallbackCtxt) == 8, "pvCallbackCtxt offset");
_Static_assert(sizeof(G_NCRYPT_PROTECT_STREAM_INFO_EX) == 16, "Win64 NCRYPT_PROTECT_STREAM_INFO_EX size");
_Static_assert(offsetof(G_NCRYPT_PROTECT_STREAM_INFO_EX, pfnStreamOutput) == 0, "Ex pfnStreamOutput offset");
_Static_assert(offsetof(G_NCRYPT_PROTECT_STREAM_INFO_EX, pvCallbackCtxt) == 8, "Ex pvCallbackCtxt offset");

typedef SECURITY_STATUS (WINAPI *fn_create_desc)(LPCWSTR, DWORD, G_NCRYPT_DESCRIPTOR_HANDLE *);
typedef SECURITY_STATUS (WINAPI *fn_close_desc)(G_NCRYPT_DESCRIPTOR_HANDLE);
typedef SECURITY_STATUS (WINAPI *fn_get_desc_info)(G_NCRYPT_DESCRIPTOR_HANDLE, const G_NCRYPT_ALLOC_PARA *, DWORD, void **);
typedef SECURITY_STATUS (WINAPI *fn_reg_name)(LPCWSTR, LPCWSTR, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_query_name)(LPCWSTR, LPWSTR, SIZE_T *, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_protect_secret)(
    G_NCRYPT_DESCRIPTOR_HANDLE, DWORD, const BYTE *, ULONG,
    const G_NCRYPT_ALLOC_PARA *, HWND, BYTE **, ULONG *);
typedef SECURITY_STATUS (WINAPI *fn_unprotect_secret)(
    G_NCRYPT_DESCRIPTOR_HANDLE *, DWORD, const BYTE *, ULONG,
    const G_NCRYPT_ALLOC_PARA *, HWND, BYTE **, ULONG *);
typedef SECURITY_STATUS (WINAPI *fn_stream_open_protect)(
    G_NCRYPT_DESCRIPTOR_HANDLE, DWORD, HWND, const G_NCRYPT_PROTECT_STREAM_INFO *, G_NCRYPT_STREAM_HANDLE *);
typedef SECURITY_STATUS (WINAPI *fn_stream_open_unprotect)(
    const G_NCRYPT_PROTECT_STREAM_INFO *, DWORD, HWND, G_NCRYPT_STREAM_HANDLE *);
typedef SECURITY_STATUS (WINAPI *fn_stream_open_unprotect_ex)(
    const G_NCRYPT_PROTECT_STREAM_INFO_EX *, DWORD, HWND, G_NCRYPT_STREAM_HANDLE *);
typedef SECURITY_STATUS (WINAPI *fn_stream_update)(G_NCRYPT_STREAM_HANDLE, const BYTE *, SIZE_T, BOOL);
typedef SECURITY_STATUS (WINAPI *fn_stream_close)(G_NCRYPT_STREAM_HANDLE);
typedef SECURITY_STATUS (WINAPI *fn_open_ksp)(G_NCRYPT_PROV_HANDLE *, LPCWSTR, DWORD);
typedef SECURITY_STATUS (WINAPI *fn_free_obj)(ULONG_PTR);

#define BIND(mod, type, name) type p##name = (type)(void *)GetProcAddress((mod), #name); CHECK(p##name)

static fn_get_desc_info g_get_desc_info;
static fn_stream_update g_stream_update;

static int g_custom_alloc_calls = 0;
static int g_custom_free_calls = 0;

static LPVOID WINAPI custom_alloc(SIZE_T cb) {
    g_custom_alloc_calls++;
    return HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, cb ? cb : 1);
}

static VOID WINAPI custom_free(LPVOID pv) {
    g_custom_free_calls++;
    if (pv) {
        HeapFree(GetProcessHeap(), 0, pv);
    }
}

typedef struct {
    BYTE *buf;
    SIZE_T len;
    SIZE_T cap;
    int finals;
    int calls;
    SECURITY_STATUS fail_status;
    WCHAR seen_rule[128];
    int saw_rule;
    G_NCRYPT_STREAM_HANDLE reenter_stream;
    SECURITY_STATUS reenter_status;
} StreamCollect;

static void collect_reset(StreamCollect *c) {
    free(c->buf);
    memset(c, 0, sizeof(*c));
}

static int collect_append(StreamCollect *c, const BYTE *pb, SIZE_T cb) {
    if (cb == 0) return 1;
    if (c->len + cb > c->cap) {
        SIZE_T next_cap = c->cap ? c->cap * 2 : 256;
        while (next_cap < c->len + cb) next_cap *= 2;
        BYTE *grown = (BYTE *)realloc(c->buf, next_cap);
        if (!grown) return 0;
        c->buf = grown;
        c->cap = next_cap;
    }
    memcpy(c->buf + c->len, pb, cb);
    c->len += cb;
    return 1;
}

static SECURITY_STATUS WINAPI stream_cb(
    void *ctx,
    const BYTE *pbData,
    SIZE_T cbData,
    BOOL fFinal
) {
    StreamCollect *c = (StreamCollect *)ctx;
    c->calls++;
    if (c->reenter_stream) {
        BYTE b = 0;
        c->reenter_status = g_stream_update(c->reenter_stream, &b, 1, FALSE);
        c->reenter_stream = NULL;
    }
    if (c->fail_status != G_ERROR_SUCCESS) {
        return c->fail_status;
    }
    if (cbData > 0 && !collect_append(c, pbData, cbData)) {
        return G_NTE_NO_MEMORY;
    }
    if (fFinal) {
        c->finals++;
    }
    return G_ERROR_SUCCESS;
}

static SECURITY_STATUS WINAPI stream_cb_ex(
    void *ctx,
    const BYTE *pbData,
    SIZE_T cbData,
    G_NCRYPT_DESCRIPTOR_HANDLE hDescriptor,
    BOOL fFinal
) {
    StreamCollect *c = (StreamCollect *)ctx;
    c->calls++;
    if (c->fail_status != G_ERROR_SUCCESS) {
        return c->fail_status;
    }
    if (!c->saw_rule) {
        void *info = NULL;
        SECURITY_STATUS st = g_get_desc_info(
            hDescriptor, NULL, G_NCRYPT_PROTECTION_INFO_TYPE_DESCRIPTOR_STR, &info);
        if (st != G_ERROR_SUCCESS || !info) {
            return st != G_ERROR_SUCCESS ? st : G_NTE_BAD_DATA;
        }
        wcsncpy(c->seen_rule, (const WCHAR *)info, 127);
        c->seen_rule[127] = 0;
        c->saw_rule = 1;
        LocalFree(info);
    }
    if (cbData > 0 && !collect_append(c, pbData, cbData)) {
        return G_NTE_NO_MEMORY;
    }
    if (fFinal) {
        c->finals++;
    }
    return G_ERROR_SUCCESS;
}

int main(void) {
    HMODULE ncrypt = LoadLibraryW(L"ncrypt.dll");
    CHECK(ncrypt != NULL);

    BIND(ncrypt, fn_create_desc, NCryptCreateProtectionDescriptor);
    BIND(ncrypt, fn_close_desc, NCryptCloseProtectionDescriptor);
    BIND(ncrypt, fn_get_desc_info, NCryptGetProtectionDescriptorInfo);
    BIND(ncrypt, fn_reg_name, NCryptRegisterProtectionDescriptorName);
    BIND(ncrypt, fn_query_name, NCryptQueryProtectionDescriptorName);
    BIND(ncrypt, fn_protect_secret, NCryptProtectSecret);
    BIND(ncrypt, fn_unprotect_secret, NCryptUnprotectSecret);
    BIND(ncrypt, fn_stream_open_protect, NCryptStreamOpenToProtect);
    BIND(ncrypt, fn_stream_open_unprotect, NCryptStreamOpenToUnprotect);
    BIND(ncrypt, fn_stream_open_unprotect_ex, NCryptStreamOpenToUnprotectEx);
    BIND(ncrypt, fn_stream_update, NCryptStreamUpdate);
    BIND(ncrypt, fn_stream_close, NCryptStreamClose);
    BIND(ncrypt, fn_open_ksp, NCryptOpenStorageProvider);
    BIND(ncrypt, fn_free_obj, NCryptFreeObject);

    g_get_desc_info = pNCryptGetProtectionDescriptorInfo;
    g_stream_update = pNCryptStreamUpdate;

    // 1. Named descriptor registration, hive isolation, 2-pass query, unaligned out, delete.
    const WCHAR *alias = L"GuestZeroNcryptAlias";
    const WCHAR *user_rule = L"LOCAL=user";
    const WCHAR *mach_rule = L"LOCAL=machine OR LOCAL=logon";

    CHECK(pNCryptRegisterProtectionDescriptorName(alias, user_rule, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptRegisterProtectionDescriptorName(alias, mach_rule, G_NCRYPT_MACHINE_KEY_FLAG) == G_ERROR_SUCCESS);

    SIZE_T needed = 0;
    CHECK(pNCryptQueryProtectionDescriptorName(alias, NULL, &needed, 0) == G_ERROR_SUCCESS);
    CHECK(needed == wcslen(user_rule) + 1);

    WCHAR small_buf[4];
    SIZE_T small_cap = 4;
    CHECK(pNCryptQueryProtectionDescriptorName(alias, small_buf, &small_cap, 0) == G_NTE_BUFFER_TOO_SMALL);
    CHECK(small_cap == needed);

    // Unaligned output buffer & unaligned SIZE_T pointer.
    BYTE unaligned_q[128];
    memset(unaligned_q, 0xCC, sizeof(unaligned_q));
    SIZE_T unaligned_cap = 32;
    memcpy(unaligned_q + 1, &unaligned_cap, sizeof(SIZE_T));
    CHECK(pNCryptQueryProtectionDescriptorName(
        alias,
        (LPWSTR)(unaligned_q + 17),
        (SIZE_T *)(unaligned_q + 1),
        G_NCRYPT_MACHINE_KEY_FLAG) == G_ERROR_SUCCESS);
    SIZE_T got_mach_len = 0;
    memcpy(&got_mach_len, unaligned_q + 1, sizeof(SIZE_T));
    CHECK(got_mach_len == wcslen(mach_rule) + 1);
    WCHAR aligned_mach[64];
    memcpy(aligned_mach, unaligned_q + 17, got_mach_len * sizeof(WCHAR));
    CHECK(wcscmp(aligned_mach, mach_rule) == 0);

    // Create named descriptor in machine scope and inspect info with LocalAlloc & custom allocator.
    G_NCRYPT_DESCRIPTOR_HANDLE h_named = NULL;
    CHECK(pNCryptCreateProtectionDescriptor(
        alias, G_NCRYPT_NAMED_DESCRIPTOR_FLAG | G_NCRYPT_MACHINE_KEY_FLAG, &h_named) == G_ERROR_SUCCESS);
    CHECK(h_named != NULL);

    void *info_local = NULL;
    CHECK(pNCryptGetProtectionDescriptorInfo(
        h_named, NULL, G_NCRYPT_PROTECTION_INFO_TYPE_DESCRIPTOR_STR, &info_local) == G_ERROR_SUCCESS);
    CHECK(info_local != NULL && wcscmp((const WCHAR *)info_local, mach_rule) == 0);
    CHECK(LocalFree(info_local) == NULL);

    // Unaligned NCRYPT_ALLOC_PARA & unaligned ppvInfo.
    BYTE alloc_raw[48];
    memset(alloc_raw, 0xAA, sizeof(alloc_raw));
    G_NCRYPT_ALLOC_PARA para = { sizeof(G_NCRYPT_ALLOC_PARA), custom_alloc, custom_free };
    memcpy(alloc_raw + 1, &para, sizeof(para));
    int before_alloc = g_custom_alloc_calls;
    CHECK(pNCryptGetProtectionDescriptorInfo(
        h_named,
        (const G_NCRYPT_ALLOC_PARA *)(alloc_raw + 1),
        G_NCRYPT_PROTECTION_INFO_TYPE_DESCRIPTOR_STR,
        (void **)(alloc_raw + 29)) == G_ERROR_SUCCESS);
    CHECK(g_custom_alloc_calls == before_alloc + 1);
    void *info_custom = NULL;
    memcpy(&info_custom, alloc_raw + 29, sizeof(void *));
    CHECK(info_custom != NULL && wcscmp((const WCHAR *)info_custom, mach_rule) == 0);
    custom_free(info_custom);
    CHECK(pNCryptCloseProtectionDescriptor(h_named) == G_ERROR_SUCCESS);
    CHECK(pNCryptCloseProtectionDescriptor(h_named) == G_NTE_INVALID_HANDLE);

    // Delete named descriptors via NULL and L"".
    CHECK(pNCryptRegisterProtectionDescriptorName(alias, NULL, 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptRegisterProtectionDescriptorName(alias, NULL, 0) == G_NTE_NOT_FOUND);
    CHECK(pNCryptRegisterProtectionDescriptorName(alias, L"", G_NCRYPT_MACHINE_KEY_FLAG) == G_ERROR_SUCCESS);
    CHECK(pNCryptQueryProtectionDescriptorName(alias, NULL, &needed, 0) == G_NTE_NOT_FOUND);
    CHECK(pNCryptCreateProtectionDescriptor(alias, G_NCRYPT_NAMED_DESCRIPTOR_FLAG, &h_named) == G_NTE_NOT_FOUND);

    // 2. One-shot NCryptProtectSecret / NCryptUnprotectSecret (multi-chunk > 64 KiB + custom allocator + NO_DECRYPT).
    const WCHAR *combo_rule = L"LOCAL=user AND LOCAL=logon";
    G_NCRYPT_DESCRIPTOR_HANDLE h_desc = NULL;
    CHECK(pNCryptCreateProtectionDescriptor(combo_rule, 0, &h_desc) == G_ERROR_SUCCESS);

    const ULONG big_len = 70000;
    BYTE *big_plain = (BYTE *)malloc(big_len);
    CHECK(big_plain != NULL);
    for (ULONG i = 0; i < big_len; i++) {
        big_plain[i] = (BYTE)((i * 73u + 19u) & 0xFFu);
    }

    BYTE *blob1 = NULL;
    ULONG blob1_len = 0;
    CHECK(pNCryptProtectSecret(
        h_desc, G_NCRYPT_SILENT_FLAG, big_plain, big_len, NULL, NULL, &blob1, &blob1_len) == G_ERROR_SUCCESS);
    CHECK(blob1 != NULL && blob1_len > big_len);

    // Randomized encryption produces distinct ciphertext for identical input.
    BYTE *blob2 = NULL;
    ULONG blob2_len = 0;
    before_alloc = g_custom_alloc_calls;
    CHECK(pNCryptProtectSecret(
        h_desc, 0, big_plain, big_len, &para, NULL, &blob2, &blob2_len) == G_ERROR_SUCCESS);
    CHECK(g_custom_alloc_calls == before_alloc + 1);
    CHECK(blob2 != NULL && blob2_len == blob1_len);
    CHECK(memcmp(blob1, blob2, blob1_len) != 0);

    // Unprotect with descriptor recovery.
    G_NCRYPT_DESCRIPTOR_HANDLE out_desc = NULL;
    BYTE *dec_plain = NULL;
    ULONG dec_len = 0;
    CHECK(pNCryptUnprotectSecret(
        &out_desc, G_NCRYPT_SILENT_FLAG, blob1, blob1_len, NULL, NULL, &dec_plain, &dec_len) == G_ERROR_SUCCESS);
    CHECK(dec_len == big_len && dec_plain != NULL && memcmp(dec_plain, big_plain, big_len) == 0);
    CHECK(out_desc != NULL);
    void *rec_rule = NULL;
    CHECK(pNCryptGetProtectionDescriptorInfo(
        out_desc, NULL, G_NCRYPT_PROTECTION_INFO_TYPE_DESCRIPTOR_STR, &rec_rule) == G_ERROR_SUCCESS);
    CHECK(wcscmp((const WCHAR *)rec_rule, combo_rule) == 0);
    CHECK(LocalFree(rec_rule) == NULL);
    CHECK(pNCryptCloseProtectionDescriptor(out_desc) == G_ERROR_SUCCESS);
    CHECK(LocalFree(dec_plain) == NULL);

    // Unprotect with custom allocator on blob2.
    before_alloc = g_custom_alloc_calls;
    CHECK(pNCryptUnprotectSecret(
        NULL, 0, blob2, blob2_len, &para, NULL, &dec_plain, &dec_len) == G_ERROR_SUCCESS);
    CHECK(g_custom_alloc_calls == before_alloc + 1);
    CHECK(dec_len == big_len && memcmp(dec_plain, big_plain, big_len) == 0);
    custom_free(dec_plain);

    // NCRYPT_UNPROTECT_NO_DECRYPT decodes header only, does not call pfnAlloc.
    G_NCRYPT_DESCRIPTOR_HANDLE hdr_only = NULL;
    before_alloc = g_custom_alloc_calls;
    CHECK(pNCryptUnprotectSecret(
        &hdr_only, G_NCRYPT_UNPROTECT_NO_DECRYPT, blob1, blob1_len, &para, NULL, NULL, NULL) == G_ERROR_SUCCESS);
    CHECK(g_custom_alloc_calls == before_alloc);
    CHECK(hdr_only != NULL);
    CHECK(pNCryptCloseProtectionDescriptor(hdr_only) == G_ERROR_SUCCESS);

    // Tamper, truncation, and trailing-byte rejection.
    BYTE *bad_blob = (BYTE *)malloc(blob1_len + 1);
    CHECK(bad_blob != NULL);
    memcpy(bad_blob, blob1, blob1_len);
    bad_blob[blob1_len / 2] ^= 0x80;
    CHECK(pNCryptUnprotectSecret(NULL, 0, bad_blob, blob1_len, NULL, NULL, &dec_plain, &dec_len) == G_NTE_BAD_DATA);
    memcpy(bad_blob, blob1, blob1_len);
    bad_blob[10] ^= 0x01; // flip salt byte (valid header, GCM auth fails)
    CHECK(pNCryptUnprotectSecret(NULL, 0, bad_blob, blob1_len, NULL, NULL, &dec_plain, &dec_len) == G_NTE_BAD_DATA);
    memcpy(bad_blob, blob1, blob1_len);
    bad_blob[24] ^= 0x01; // flip descriptor byte in header
    CHECK(pNCryptUnprotectSecret(NULL, 0, bad_blob, blob1_len, NULL, NULL, &dec_plain, &dec_len) == G_NTE_BAD_DATA);
    memcpy(bad_blob, blob1, blob1_len);
    bad_blob[blob1_len] = 0x42; // trailing garbage
    CHECK(pNCryptUnprotectSecret(NULL, 0, bad_blob, blob1_len + 1, NULL, NULL, &dec_plain, &dec_len) == G_NTE_BAD_DATA);
    CHECK(pNCryptUnprotectSecret(NULL, 0, blob1, blob1_len - 1, NULL, NULL, &dec_plain, &dec_len) == G_NTE_BAD_DATA);
    free(bad_blob);

    // 3. Cross-interop: decrypt one-shot blob1 via NCryptStreamOpenToUnprotectEx (5-arg callback + reentrant info query).
    StreamCollect dec_ex;
    memset(&dec_ex, 0, sizeof(dec_ex));
    G_NCRYPT_PROTECT_STREAM_INFO_EX ex_info = { stream_cb_ex, &dec_ex };
    G_NCRYPT_STREAM_HANDLE h_unp_ex = NULL;
    CHECK(pNCryptStreamOpenToUnprotectEx(&ex_info, G_NCRYPT_SILENT_FLAG, NULL, &h_unp_ex) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamUpdate(h_unp_ex, blob1, 11, FALSE) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamUpdate(h_unp_ex, blob1 + 11, 29, FALSE) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamUpdate(h_unp_ex, blob1 + 40, blob1_len - 40, TRUE) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamClose(h_unp_ex) == G_ERROR_SUCCESS);
    CHECK(dec_ex.finals == 1 && dec_ex.saw_rule == 1 && wcscmp(dec_ex.seen_rule, combo_rule) == 0);
    CHECK(dec_ex.len == big_len && memcmp(dec_ex.buf, big_plain, big_len) == 0);
    collect_reset(&dec_ex);

    CHECK(LocalFree(blob1) == NULL);
    custom_free(blob2);
    free(big_plain);

    // 4. Streaming protect -> unprotect (small chunks + empty final + re-entrancy guard) + interop with NCryptUnprotectSecret.
    StreamCollect enc_col;
    memset(&enc_col, 0, sizeof(enc_col));
    G_NCRYPT_PROTECT_STREAM_INFO pinfo = { stream_cb, &enc_col };
    G_NCRYPT_STREAM_HANDLE h_enc = NULL;
    CHECK(pNCryptStreamOpenToProtect(h_desc, 0, NULL, &pinfo, &h_enc) == G_ERROR_SUCCESS);
    // Closing descriptor after stream open must not break active stream.
    CHECK(pNCryptCloseProtectionDescriptor(h_desc) == G_ERROR_SUCCESS);
    enc_col.reenter_stream = h_enc;

    const char *msg = "guest-local-stream-authenticated-payload-v1";
    SIZE_T msg_len = strlen(msg);
    CHECK(pNCryptStreamUpdate(h_enc, (const BYTE *)msg, 10, FALSE) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamUpdate(h_enc, (const BYTE *)msg + 10, msg_len - 10, FALSE) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamUpdate(h_enc, NULL, 0, TRUE) == G_ERROR_SUCCESS);
    CHECK(enc_col.reenter_status == G_NTE_BAD_KEY_STATE);
    CHECK(pNCryptStreamUpdate(h_enc, (const BYTE *)msg, 1, TRUE) == G_NTE_BAD_KEY_STATE);
    CHECK(pNCryptStreamClose(h_enc) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamClose(h_enc) == G_NTE_INVALID_HANDLE);
    CHECK(enc_col.finals == 1 && enc_col.len > msg_len);

    // Decrypt streaming output via NCryptStreamOpenToUnprotect (7-byte chunks + trailing empty final).
    StreamCollect dec_col;
    memset(&dec_col, 0, sizeof(dec_col));
    G_NCRYPT_PROTECT_STREAM_INFO uinfo = { stream_cb, &dec_col };
    G_NCRYPT_STREAM_HANDLE h_dec = NULL;
    CHECK(pNCryptStreamOpenToUnprotect(&uinfo, 0, NULL, &h_dec) == G_ERROR_SUCCESS);
    for (SIZE_T off = 0; off < enc_col.len; off += 7) {
        SIZE_T take = (enc_col.len - off < 7) ? (enc_col.len - off) : 7;
        CHECK(pNCryptStreamUpdate(h_dec, enc_col.buf + off, take, FALSE) == G_ERROR_SUCCESS);
    }
    CHECK(pNCryptStreamUpdate(h_dec, NULL, 0, TRUE) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamClose(h_dec) == G_ERROR_SUCCESS);
    CHECK(dec_col.finals == 1 && dec_col.len == msg_len && memcmp(dec_col.buf, msg, msg_len) == 0);
    collect_reset(&dec_col);

    // Decrypt streaming output via one-shot NCryptUnprotectSecret.
    CHECK(pNCryptUnprotectSecret(
        NULL, 0, enc_col.buf, (ULONG)enc_col.len, NULL, NULL, &dec_plain, &dec_len) == G_ERROR_SUCCESS);
    CHECK(dec_len == msg_len && memcmp(dec_plain, msg, msg_len) == 0);
    CHECK(LocalFree(dec_plain) == NULL);

    // Callback error propagation & truncated stream failure.
    StreamCollect fail_col;
    memset(&fail_col, 0, sizeof(fail_col));
    fail_col.fail_status = G_NTE_NO_MEMORY;
    G_NCRYPT_PROTECT_STREAM_INFO fail_info = { stream_cb, &fail_col };
    G_NCRYPT_STREAM_HANDLE h_fail = NULL;
    CHECK(pNCryptStreamOpenToUnprotect(&fail_info, 0, NULL, &h_fail) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamUpdate(h_fail, enc_col.buf, enc_col.len, TRUE) == G_NTE_NO_MEMORY);
    CHECK(pNCryptStreamUpdate(h_fail, NULL, 0, TRUE) == G_NTE_BAD_KEY_STATE);
    CHECK(pNCryptStreamClose(h_fail) == G_ERROR_SUCCESS);

    StreamCollect trunc_col;
    memset(&trunc_col, 0, sizeof(trunc_col));
    G_NCRYPT_PROTECT_STREAM_INFO trunc_info = { stream_cb, &trunc_col };
    G_NCRYPT_STREAM_HANDLE h_trunc = NULL;
    CHECK(pNCryptStreamOpenToUnprotect(&trunc_info, 0, NULL, &h_trunc) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamUpdate(h_trunc, enc_col.buf, enc_col.len - 1, TRUE) == G_NTE_BAD_DATA);
    CHECK(pNCryptStreamClose(h_trunc) == G_ERROR_SUCCESS);

    G_NCRYPT_STREAM_HANDLE h_trail = NULL;
    BYTE extra = 0x99;
    CHECK(pNCryptStreamOpenToUnprotect(&trunc_info, 0, NULL, &h_trail) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamUpdate(h_trail, enc_col.buf, enc_col.len, FALSE) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamUpdate(h_trail, &extra, 1, TRUE) == G_NTE_BAD_DATA);
    CHECK(pNCryptStreamClose(h_trail) == G_ERROR_SUCCESS);
    collect_reset(&trunc_col);
    collect_reset(&enc_col);

    // 0-byte stream roundtrip.
    G_NCRYPT_DESCRIPTOR_HANDLE h_zero = NULL;
    CHECK(pNCryptCreateProtectionDescriptor(L"LOCAL=user", 0, &h_zero) == G_ERROR_SUCCESS);
    StreamCollect z_enc, z_dec;
    memset(&z_enc, 0, sizeof(z_enc));
    memset(&z_dec, 0, sizeof(z_dec));
    G_NCRYPT_PROTECT_STREAM_INFO ze_info = { stream_cb, &z_enc };
    G_NCRYPT_PROTECT_STREAM_INFO zd_info = { stream_cb, &z_dec };
    G_NCRYPT_STREAM_HANDLE hz1 = NULL, hz2 = NULL;
    CHECK(pNCryptStreamOpenToProtect(h_zero, 0, NULL, &ze_info, &hz1) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamUpdate(hz1, NULL, 0, TRUE) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamClose(hz1) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamOpenToUnprotect(&zd_info, 0, NULL, &hz2) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamUpdate(hz2, z_enc.buf, z_enc.len, TRUE) == G_ERROR_SUCCESS);
    CHECK(pNCryptStreamClose(hz2) == G_ERROR_SUCCESS);
    CHECK(z_dec.finals == 1 && z_dec.len == 0);
    collect_reset(&z_enc);
    collect_reset(&z_dec);

    // 5. Negative ABI, grammar, non-local provider, handle isolation, overlap, and memory access checks.
    G_NCRYPT_DESCRIPTOR_HANDLE bad_h = NULL;
    CHECK(pNCryptCreateProtectionDescriptor(L"LOCAL=user", 0x100u, &bad_h) == G_NTE_BAD_FLAGS);
    CHECK(pNCryptCreateProtectionDescriptor(L"", 0, &bad_h) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptCreateProtectionDescriptor(L"LOCAL=bogus", 0, &bad_h) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptCreateProtectionDescriptor(L"LOCAL=user and LOCAL=machine", 0, &bad_h) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptCreateProtectionDescriptor(L"SID=S-1-5-18", 0, &bad_h) == G_NTE_NOT_SUPPORTED);
    CHECK(pNCryptCreateProtectionDescriptor(L"SDDL=O:SY", 0, &bad_h) == G_NTE_NOT_SUPPORTED);
    CHECK(pNCryptCreateProtectionDescriptor(L"WEBCREDENTIALS=acct", 0, &bad_h) == G_NTE_NOT_SUPPORTED);
    CHECK(pNCryptCreateProtectionDescriptor(L"LOCAL=user OR SID=S-1-5-18", 0, &bad_h) == G_NTE_NOT_SUPPORTED);

    // Invalid NCRYPT_ALLOC_PARA & zero-length NCryptProtectSecret & overlapping outputs.
    G_NCRYPT_ALLOC_PARA bad_para = { 12, custom_alloc, custom_free };
    void *dummy_info = NULL;
    CHECK(pNCryptGetProtectionDescriptorInfo(
        h_zero, &bad_para, G_NCRYPT_PROTECTION_INFO_TYPE_DESCRIPTOR_STR, &dummy_info) == G_NTE_INVALID_PARAMETER);
    G_NCRYPT_ALLOC_PARA null_free = { sizeof(G_NCRYPT_ALLOC_PARA), custom_alloc, NULL };
    CHECK(pNCryptGetProtectionDescriptorInfo(
        h_zero, &null_free, G_NCRYPT_PROTECTION_INFO_TYPE_DESCRIPTOR_STR, &dummy_info) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptGetProtectionDescriptorInfo(h_zero, NULL, 99u, &dummy_info) == G_NTE_INVALID_PARAMETER);

    BYTE one_byte = 0x55;
    BYTE *tmp_blob = NULL;
    ULONG tmp_len = 0;
    CHECK(pNCryptProtectSecret(h_zero, 0, &one_byte, 0, NULL, NULL, &tmp_blob, &tmp_len) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptProtectSecret(h_zero, 0x80u, &one_byte, 1, NULL, NULL, &tmp_blob, &tmp_len) == G_NTE_BAD_FLAGS);
    BYTE overlap_buf[16];
    CHECK(pNCryptProtectSecret(
        h_zero, 0, &one_byte, 1, NULL, NULL, (BYTE **)overlap_buf, (ULONG *)(overlap_buf + 4)) == G_NTE_INVALID_PARAMETER);

    // Cross-handle isolation with KSP provider handle.
    G_NCRYPT_PROV_HANDLE ksp = 0;
    CHECK(pNCryptOpenStorageProvider(&ksp, L"Microsoft Software Key Storage Provider", 0) == G_ERROR_SUCCESS);
    CHECK(pNCryptCloseProtectionDescriptor((G_NCRYPT_DESCRIPTOR_HANDLE)ksp) == G_NTE_INVALID_HANDLE);
    CHECK(pNCryptStreamClose((G_NCRYPT_STREAM_HANDLE)ksp) == G_NTE_INVALID_HANDLE);
    CHECK(pNCryptFreeObject((ULONG_PTR)h_zero) == G_NTE_INVALID_HANDLE);
    CHECK(pNCryptStreamClose((G_NCRYPT_STREAM_HANDLE)h_zero) == G_NTE_INVALID_HANDLE);
    CHECK(pNCryptFreeObject(ksp) == G_ERROR_SUCCESS);

    // Inaccessible / read-only guest memory checks.
    BYTE *noacc = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    BYTE *ro = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    CHECK(noacc != NULL && ro != NULL);
    CHECK(pNCryptCreateProtectionDescriptor((LPCWSTR)noacc, 0, &bad_h) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptCreateProtectionDescriptor(L"LOCAL=user", 0, (G_NCRYPT_DESCRIPTOR_HANDLE *)ro) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptProtectSecret(h_zero, 0, noacc, 16, NULL, NULL, &tmp_blob, &tmp_len) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptProtectSecret(h_zero, 0, &one_byte, 1, NULL, NULL, (BYTE **)ro, &tmp_len) == G_NTE_INVALID_PARAMETER);
    CHECK(pNCryptStreamOpenToProtect(h_zero, 0, NULL, (const G_NCRYPT_PROTECT_STREAM_INFO *)noacc, &hz1) == G_NTE_INVALID_PARAMETER);
    CHECK(VirtualFree(noacc, 0, MEM_RELEASE));
    CHECK(VirtualFree(ro, 0, MEM_RELEASE));

    CHECK(pNCryptCloseProtectionDescriptor(h_zero) == G_ERROR_SUCCESS);
    CHECK(g_custom_alloc_calls == g_custom_free_calls);

    puts("PASS zero_ncryptdesc");
    return 0;
}
