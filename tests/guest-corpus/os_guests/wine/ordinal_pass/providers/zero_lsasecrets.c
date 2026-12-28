// Dynamic Win64 guest verification for advapi32.dll and sechost.dll LSA secret APIs:
// LsaCreateSecret, LsaOpenSecret, LsaQuerySecret, LsaDelete (and interop with
// LsaOpenPolicy, LsaClose, LsaFreeMemory, LsaSetSecret, LsaStorePrivateData,
// LsaRetrievePrivateData).
#undef _WIN32_WINNT
#include "check.h"
#include <ntsecapi.h>
#include <stddef.h>

_Static_assert(sizeof(LSA_UNICODE_STRING) == 16, "Win64 LSA_UNICODE_STRING size");
_Static_assert(offsetof(LSA_UNICODE_STRING, Length) == 0, "Length offset");
_Static_assert(offsetof(LSA_UNICODE_STRING, MaximumLength) == 2, "MaximumLength offset");
_Static_assert(offsetof(LSA_UNICODE_STRING, Buffer) == 8, "Buffer offset");
_Static_assert(sizeof(LSA_OBJECT_ATTRIBUTES) == 48, "Win64 LSA_OBJECT_ATTRIBUTES size");
_Static_assert(sizeof(LARGE_INTEGER) == 8, "Win64 LARGE_INTEGER size");

#define ST_SUCCESS              ((LONG)0x00000000)
#define ST_INVALID_HANDLE       ((LONG)0xC0000008u)
#define ST_INVALID_PARAMETER    ((LONG)0xC000000Du)
#define ST_ACCESS_DENIED        ((LONG)0xC0000022u)
#define ST_OBJECT_TYPE_MISMATCH ((LONG)0xC0000024u)
#define ST_OBJECT_NAME_NOT_FOUND ((LONG)0xC0000034u)
#define ST_OBJECT_NAME_COLLISION ((LONG)0xC0000035u)
#define ST_NAME_TOO_LONG        ((LONG)0xC0000106u)

#define TEST_SECRET_SET_VALUE    0x00000001u
#define TEST_SECRET_QUERY_VALUE  0x00000002u
#define TEST_SECRET_ALL_ACCESS   0x000F0003u
#define TEST_POLICY_GET_PRIVATE  0x00000004u
#define TEST_POLICY_CREATE_SECRET 0x00000020u
#define TEST_POLICY_EXECUTE      0x00020801u

typedef LONG (WINAPI *lsa_open_policy_fn)(PLSA_UNICODE_STRING, PLSA_OBJECT_ATTRIBUTES, ACCESS_MASK, PLSA_HANDLE);
typedef LONG (WINAPI *lsa_close_fn)(LSA_HANDLE);
typedef LONG (WINAPI *lsa_free_fn)(PVOID);
typedef LONG (WINAPI *lsa_create_secret_fn)(LSA_HANDLE, PLSA_UNICODE_STRING, ACCESS_MASK, PLSA_HANDLE);
typedef LONG (WINAPI *lsa_open_secret_fn)(LSA_HANDLE, PLSA_UNICODE_STRING, ACCESS_MASK, PLSA_HANDLE);
typedef LONG (WINAPI *lsa_set_secret_fn)(LSA_HANDLE, PLSA_UNICODE_STRING, PLSA_UNICODE_STRING);
typedef LONG (WINAPI *lsa_query_secret_fn)(
    LSA_HANDLE, PLSA_UNICODE_STRING *, PLARGE_INTEGER, PLSA_UNICODE_STRING *, PLARGE_INTEGER);
typedef LONG (WINAPI *lsa_delete_fn)(LSA_HANDLE);
typedef LONG (WINAPI *lsa_store_priv_fn)(LSA_HANDLE, PLSA_UNICODE_STRING, PLSA_UNICODE_STRING);
typedef LONG (WINAPI *lsa_retrieve_priv_fn)(LSA_HANDLE, PLSA_UNICODE_STRING, PLSA_UNICODE_STRING *);

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var)

static void pack_unaligned_ustr(BYTE *raw_out, BYTE *raw_buf, const WCHAR *text) {
    size_t chars = wcslen(text);
    USHORT bytes = (USHORT)(chars * sizeof(WCHAR));
    raw_buf[0] = 0x5a;
    if (bytes > 0) {
        memcpy(raw_buf + 1, text, bytes);
    }
    raw_buf[bytes + 1] = 0x5a;
    LSA_UNICODE_STRING us;
    us.Length = bytes;
    us.MaximumLength = bytes;
    us.Buffer = (PWSTR)(raw_buf + 1);
    raw_out[0] = 0xa5;
    memcpy(raw_out + 1, &us, sizeof(us));
    raw_out[sizeof(us) + 1] = 0xa5;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE adv = LoadLibraryA("advapi32.dll");
    HMODULE sec = LoadLibraryA("sechost.dll");
    CHECK(adv && sec && is_port_builtin(adv) && is_port_builtin(sec));

    GET(adv, lsa_open_policy_fn, advOpenPolicy, LsaOpenPolicy);
    GET(adv, lsa_close_fn, advClose, LsaClose);
    GET(adv, lsa_free_fn, advFree, LsaFreeMemory);
    GET(adv, lsa_create_secret_fn, advCreateSecret, LsaCreateSecret);
    GET(adv, lsa_open_secret_fn, advOpenSecret, LsaOpenSecret);
    GET(adv, lsa_set_secret_fn, advSetSecret, LsaSetSecret);
    GET(adv, lsa_query_secret_fn, advQuerySecret, LsaQuerySecret);
    GET(adv, lsa_delete_fn, advDelete, LsaDelete);
    GET(adv, lsa_store_priv_fn, advStorePriv, LsaStorePrivateData);
    GET(adv, lsa_retrieve_priv_fn, advRetrievePriv, LsaRetrievePrivateData);

    GET(sec, lsa_create_secret_fn, secCreateSecret, LsaCreateSecret);
    GET(sec, lsa_open_secret_fn, secOpenSecret, LsaOpenSecret);
    GET(sec, lsa_query_secret_fn, secQuerySecret, LsaQuerySecret);
    GET(sec, lsa_delete_fn, secDelete, LsaDelete);

    LSA_OBJECT_ATTRIBUTES oa;
    memset(&oa, 0, sizeof(oa));
    oa.Length = sizeof(oa);

    LSA_HANDLE pol = NULL;
    CHECK(advOpenPolicy(NULL, &oa, TEST_POLICY_EXECUTE, &pol) == ST_SUCCESS);
    CHECK(pol != NULL);

    /* Unaligned LSA_UNICODE_STRING and unaligned output handle slot. */
    BYTE name_raw[sizeof(LSA_UNICODE_STRING) + 2];
    BYTE name_buf[128];
    pack_unaligned_ustr(name_raw, name_buf, L"L$GuestMissingSecret");

    BYTE handle_raw[sizeof(LSA_HANDLE) + 2];
    memset(handle_raw, 0x33, sizeof(handle_raw));
    LSA_HANDLE sentinel = (LSA_HANDLE)(uintptr_t)0x1234;

    /* 1. LsaCreateSecret: parameter, invalid handle, and policy-access checks on both DLLs. */
    CHECK(advCreateSecret(pol, (PLSA_UNICODE_STRING)(name_raw + 1), TEST_SECRET_ALL_ACCESS, NULL) ==
          ST_INVALID_PARAMETER);
    CHECK(secCreateSecret(pol, (PLSA_UNICODE_STRING)(name_raw + 1), TEST_SECRET_ALL_ACCESS, NULL) ==
          ST_INVALID_PARAMETER);

    memcpy(handle_raw + 1, &sentinel, sizeof(sentinel));
    CHECK(advCreateSecret(NULL, (PLSA_UNICODE_STRING)(name_raw + 1), TEST_SECRET_ALL_ACCESS,
                          (PLSA_HANDLE)(handle_raw + 1)) == ST_INVALID_HANDLE);
    LSA_HANDLE out_h = sentinel;
    memcpy(&out_h, handle_raw + 1, sizeof(out_h));
    CHECK(out_h == NULL && handle_raw[0] == 0x33 && handle_raw[sizeof(LSA_HANDLE) + 1] == 0x33);

    memcpy(handle_raw + 1, &sentinel, sizeof(sentinel));
    CHECK(advCreateSecret(pol, (PLSA_UNICODE_STRING)(name_raw + 1), TEST_SECRET_ALL_ACCESS,
                          (PLSA_HANDLE)(handle_raw + 1)) == ST_ACCESS_DENIED);
    memcpy(&out_h, handle_raw + 1, sizeof(out_h));
    CHECK(out_h == NULL);

    memcpy(handle_raw + 1, &sentinel, sizeof(sentinel));
    CHECK(secCreateSecret(pol, (PLSA_UNICODE_STRING)(name_raw + 1), TEST_SECRET_ALL_ACCESS,
                          (PLSA_HANDLE)(handle_raw + 1)) == ST_ACCESS_DENIED);
    memcpy(&out_h, handle_raw + 1, sizeof(out_h));
    CHECK(out_h == NULL);

    /* 2. LsaOpenSecret: validation, M$ denial, name-too-long, and missing-secret behavior. */
    CHECK(advOpenSecret(pol, (PLSA_UNICODE_STRING)(name_raw + 1), TEST_SECRET_QUERY_VALUE, NULL) ==
          ST_INVALID_PARAMETER);
    CHECK(secOpenSecret(NULL, (PLSA_UNICODE_STRING)(name_raw + 1), TEST_SECRET_QUERY_VALUE,
                        (PLSA_HANDLE)(handle_raw + 1)) == ST_INVALID_HANDLE);

    memcpy(handle_raw + 1, &sentinel, sizeof(sentinel));
    CHECK(advOpenSecret(pol, (PLSA_UNICODE_STRING)(name_raw + 1), TEST_SECRET_QUERY_VALUE,
                        (PLSA_HANDLE)(handle_raw + 1)) == ST_OBJECT_NAME_NOT_FOUND);
    memcpy(&out_h, handle_raw + 1, sizeof(out_h));
    CHECK(out_h == NULL && handle_raw[0] == 0x33 && handle_raw[sizeof(LSA_HANDLE) + 1] == 0x33);

    memcpy(handle_raw + 1, &sentinel, sizeof(sentinel));
    CHECK(secOpenSecret(pol, (PLSA_UNICODE_STRING)(name_raw + 1), TEST_SECRET_QUERY_VALUE,
                        (PLSA_HANDLE)(handle_raw + 1)) == ST_OBJECT_NAME_NOT_FOUND);
    memcpy(&out_h, handle_raw + 1, sizeof(out_h));
    CHECK(out_h == NULL);

    /* Invalid names: empty, odd length, Length > MaximumLength, backslash, bare prefix. */
    LSA_UNICODE_STRING bad_empty = {0, 0, NULL};
    CHECK(advOpenSecret(pol, &bad_empty, TEST_SECRET_QUERY_VALUE, &out_h) == ST_INVALID_PARAMETER);
    WCHAR odd_buf[4] = L"abc";
    LSA_UNICODE_STRING bad_odd = {3, 6, odd_buf};
    CHECK(advOpenSecret(pol, &bad_odd, TEST_SECRET_QUERY_VALUE, &out_h) == ST_INVALID_PARAMETER);
    LSA_UNICODE_STRING bad_bounds = {6, 4, odd_buf};
    CHECK(secOpenSecret(pol, &bad_bounds, TEST_SECRET_QUERY_VALUE, &out_h) == ST_INVALID_PARAMETER);

    pack_unaligned_ustr(name_raw, name_buf, L"Bad\\Name");
    CHECK(advOpenSecret(pol, (PLSA_UNICODE_STRING)(name_raw + 1), TEST_SECRET_QUERY_VALUE, &out_h) ==
          ST_INVALID_PARAMETER);
    pack_unaligned_ustr(name_raw, name_buf, L"L$");
    CHECK(secOpenSecret(pol, (PLSA_UNICODE_STRING)(name_raw + 1), TEST_SECRET_QUERY_VALUE, &out_h) ==
          ST_INVALID_PARAMETER);
    pack_unaligned_ustr(name_raw, name_buf, L"M$MachineOnly");
    CHECK(advOpenSecret(pol, (PLSA_UNICODE_STRING)(name_raw + 1), TEST_SECRET_QUERY_VALUE, &out_h) ==
          ST_ACCESS_DENIED);

    WCHAR long_name[130];
    for (int i = 0; i < 129; ++i) long_name[i] = L'S';
    long_name[129] = 0;
    LSA_UNICODE_STRING too_long = {129 * 2, 129 * 2, long_name};
    CHECK(secOpenSecret(pol, &too_long, TEST_SECRET_QUERY_VALUE, &out_h) == ST_NAME_TOO_LONG);

    /* 3. LsaQuerySecret & LsaSetSecret: wrong handle type, invalid handle, overlapping outputs. */
    PLSA_UNICODE_STRING cur_val = (PLSA_UNICODE_STRING)(uintptr_t)0x5555;
    PLSA_UNICODE_STRING old_val = (PLSA_UNICODE_STRING)(uintptr_t)0x6666;
    LARGE_INTEGER cur_ts, old_ts;
    cur_ts.QuadPart = 1111;
    old_ts.QuadPart = 2222;
    CHECK(advQuerySecret(NULL, &cur_val, &cur_ts, &old_val, &old_ts) == ST_INVALID_HANDLE);
    CHECK(cur_val == NULL && old_val == NULL && cur_ts.QuadPart == 1111 && old_ts.QuadPart == 2222);

    cur_val = (PLSA_UNICODE_STRING)(uintptr_t)0x5555;
    old_val = (PLSA_UNICODE_STRING)(uintptr_t)0x6666;
    CHECK(secQuerySecret(pol, &cur_val, &cur_ts, &old_val, &old_ts) == ST_OBJECT_TYPE_MISMATCH);
    CHECK(cur_val == NULL && old_val == NULL && cur_ts.QuadPart == 1111 && old_ts.QuadPart == 2222);

    CHECK(advQuerySecret(pol, &cur_val, NULL, &cur_val, NULL) == ST_INVALID_PARAMETER);
    CHECK(advSetSecret(pol, NULL, NULL) == ST_OBJECT_TYPE_MISMATCH);
    CHECK(advSetSecret(NULL, NULL, NULL) == ST_INVALID_HANDLE);

    /* 4. LsaDelete: policy handles cannot be deleted and stay open; non-LSA handles rejected. */
    CHECK(advDelete(NULL) == ST_INVALID_HANDLE);
    CHECK(secDelete(NULL) == ST_INVALID_HANDLE);
    CHECK(advDelete(pol) == ST_INVALID_PARAMETER);
    CHECK(secDelete(pol) == ST_INVALID_PARAMETER);

    HANDLE ev = CreateEventA(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    CHECK(advDelete(ev) == ST_INVALID_HANDLE);
    CHECK(secDelete(ev) == ST_INVALID_HANDLE);
    CHECK(CloseHandle(ev));

    /* Policy handle must remain open after failed LsaDelete, then close cleanly. */
    pack_unaligned_ustr(name_raw, name_buf, L"L$GuestMissingSecret");
    CHECK(advOpenSecret(pol, (PLSA_UNICODE_STRING)(name_raw + 1), TEST_SECRET_QUERY_VALUE, &out_h) ==
          ST_OBJECT_NAME_NOT_FOUND);
    CHECK(advClose(pol) == ST_SUCCESS);
    CHECK(advDelete(pol) == ST_INVALID_HANDLE);
    CHECK(secDelete(pol) == ST_INVALID_HANDLE);

    /* 5. Legitimate policy access boundary: standard guest gets ACCESS_DENIED;
          if running elevated, verify full create/set/open/query/private-data/delete round-trip. */
    LSA_HANDLE admin_pol = (LSA_HANDLE)(uintptr_t)0x9999;
    LONG admin_rc = advOpenPolicy(
        NULL, &oa, TEST_POLICY_CREATE_SECRET | TEST_POLICY_GET_PRIVATE, &admin_pol);
    CHECK(admin_rc == ST_ACCESS_DENIED || admin_rc == ST_SUCCESS);
    if (admin_rc == ST_ACCESS_DENIED) {
        CHECK(admin_pol == NULL);
    } else {
        CHECK(admin_pol != NULL);
        pack_unaligned_ustr(name_raw, name_buf, L"L$GuestZeroSecretTest");
        LSA_HANDLE h1 = NULL, h2 = NULL;
        CHECK(advCreateSecret(admin_pol, (PLSA_UNICODE_STRING)(name_raw + 1),
                              TEST_SECRET_ALL_ACCESS, &h1) == ST_SUCCESS);
        CHECK(h1 != NULL);
        CHECK(secCreateSecret(admin_pol, (PLSA_UNICODE_STRING)(name_raw + 1),
                              TEST_SECRET_ALL_ACCESS, &h2) == ST_OBJECT_NAME_COLLISION);
        CHECK(h2 == NULL);

        BYTE v1_raw[sizeof(LSA_UNICODE_STRING) + 2];
        BYTE v1_buf[64];
        pack_unaligned_ustr(v1_raw, v1_buf, L"SecretValueOne");
        CHECK(advSetSecret(h1, (PLSA_UNICODE_STRING)(v1_raw + 1), NULL) == ST_SUCCESS);

        CHECK(secOpenSecret(admin_pol, (PLSA_UNICODE_STRING)(name_raw + 1),
                            TEST_SECRET_QUERY_VALUE, &h2) == ST_SUCCESS);
        CHECK(h2 != NULL);
        CHECK(advSetSecret(h2, (PLSA_UNICODE_STRING)(v1_raw + 1), NULL) == ST_ACCESS_DENIED);
        CHECK(secDelete(h2) == ST_ACCESS_DENIED);

        PLSA_UNICODE_STRING q_cur = NULL, q_old = NULL;
        LARGE_INTEGER q_ct, q_ot;
        q_ct.QuadPart = 0;
        q_ot.QuadPart = 0;
        CHECK(secQuerySecret(h2, &q_cur, &q_ct, &q_old, &q_ot) == ST_SUCCESS);
        CHECK(q_cur != NULL && q_old == NULL && q_ct.QuadPart > 0);
        CHECK(q_cur->Length == 14 * sizeof(WCHAR) &&
              memcmp(q_cur->Buffer, L"SecretValueOne", q_cur->Length) == 0);
        CHECK(advFree(q_cur) == ST_SUCCESS);

        PLSA_UNICODE_STRING priv = NULL;
        CHECK(advRetrievePriv(admin_pol, (PLSA_UNICODE_STRING)(name_raw + 1), &priv) == ST_SUCCESS);
        CHECK(priv != NULL && priv->Length == 14 * sizeof(WCHAR) &&
              memcmp(priv->Buffer, L"SecretValueOne", priv->Length) == 0);
        CHECK(advFree(priv) == ST_SUCCESS);

        CHECK(secDelete(h1) == ST_SUCCESS);
        CHECK(advClose(h1) == ST_INVALID_HANDLE);
        CHECK(advClose(h2) == ST_SUCCESS);
        CHECK(advStorePriv(admin_pol, (PLSA_UNICODE_STRING)(name_raw + 1), NULL) ==
              ST_OBJECT_NAME_NOT_FOUND);
        CHECK(advClose(admin_pol) == ST_SUCCESS);
    }

    puts("PASS zero_lsasecrets");
    return 0;
}
