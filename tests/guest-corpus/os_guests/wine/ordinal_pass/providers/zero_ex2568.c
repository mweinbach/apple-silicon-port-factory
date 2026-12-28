// Verified Win64 dynamic guest test for local non-secret caller-provided
// SEC_WINNT_AUTH_IDENTITY_EX2 unmarshaling in sspicli.dll (no authentication,
// credentials, packed/protected blobs, or host data):
//   SECURITY_STATUS WINAPI SspiUnmarshalAuthIdentityInternal(
//       DWORD len, const BYTE *data, void **out, DWORD *optionalLen)
//
// Retail AMD64 reference: sspicli.dll 10.0.26100.712:
//   - SspiUnmarshalAuthIdentityInternal (RVA 0xeeb0): unmarshals a caller-
//     supplied EX2 buffer (Version=0x201, cbHeaderLength=48,
//     cbStructureLength==len<=0xfff7, Flags 2 or 6, zero reserved padding,
//     zero PackedCredentialsOffset/Length, contiguous UTF-16 user/domain/
//     package payload immediately after the 48-byte header) into an
//     independent LocalAlloc(len + 2) copy with two trailing zero bytes,
//     writing len to *optionalLen when non-NULL.
//   - SspiUnmarshalAuthIdentity (RVA 0x13800): forwards with optionalLen=NULL.
//   - Rejects malformed lengths, integer overflow, and unknown versions with
//     SEC_E_INVALID_TOKEN (0x80090308), clearing *out to NULL and leaving
//     *optionalLen untouched.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define Z_SEC_E_OK                  ((LONG)0x00000000L)
#define Z_SEC_E_INVALID_TOKEN       ((LONG)0x80090308L)
#define Z_SEC_E_INVALID_PARAMETER   ((LONG)0x8009035DL)

#define Z_EX2_VERSION               0x00000201u
#define Z_EX2_HEADER_LEN            48u
#define Z_EX2_MAX_LEN               0xFFF7u
#define Z_FLAG_UNICODE              0x00000002u
#define Z_FLAG_MARSHALLED           0x00000004u
#define Z_FLAG_UNICODE_MARSHALLED   (Z_FLAG_UNICODE | Z_FLAG_MARSHALLED)
#define Z_PAGE_STRIDE               0x4000u

typedef struct {
    DWORD Version;
    WORD  cbHeaderLength;
    WORD  Reserved0;
    DWORD cbStructureLength;
    DWORD UserOffset;
    WORD  UserLength;
    WORD  Reserved1;
    DWORD DomainOffset;
    WORD  DomainLength;
    WORD  Reserved2;
    DWORD PackedCredentialsOffset;
    WORD  PackedCredentialsLength;
    WORD  Reserved3;
    DWORD Flags;
    DWORD PackageListOffset;
    WORD  PackageListLength;
    WORD  Reserved4;
} Z_EX2_HEADER;

_Static_assert(sizeof(Z_EX2_HEADER) == Z_EX2_HEADER_LEN, "EX2 header size");
_Static_assert(offsetof(Z_EX2_HEADER, Version) == 0x00u, "Version");
_Static_assert(offsetof(Z_EX2_HEADER, cbHeaderLength) == 0x04u, "cbHeaderLength");
_Static_assert(offsetof(Z_EX2_HEADER, Reserved0) == 0x06u, "Reserved0");
_Static_assert(offsetof(Z_EX2_HEADER, cbStructureLength) == 0x08u, "cbStructureLength");
_Static_assert(offsetof(Z_EX2_HEADER, UserOffset) == 0x0Cu, "UserOffset");
_Static_assert(offsetof(Z_EX2_HEADER, UserLength) == 0x10u, "UserLength");
_Static_assert(offsetof(Z_EX2_HEADER, Reserved1) == 0x12u, "Reserved1");
_Static_assert(offsetof(Z_EX2_HEADER, DomainOffset) == 0x14u, "DomainOffset");
_Static_assert(offsetof(Z_EX2_HEADER, DomainLength) == 0x18u, "DomainLength");
_Static_assert(offsetof(Z_EX2_HEADER, Reserved2) == 0x1Au, "Reserved2");
_Static_assert(offsetof(Z_EX2_HEADER, PackedCredentialsOffset) == 0x1Cu, "PackedCredentialsOffset");
_Static_assert(offsetof(Z_EX2_HEADER, PackedCredentialsLength) == 0x20u, "PackedCredentialsLength");
_Static_assert(offsetof(Z_EX2_HEADER, Reserved3) == 0x22u, "Reserved3");
_Static_assert(offsetof(Z_EX2_HEADER, Flags) == 0x24u, "Flags");
_Static_assert(offsetof(Z_EX2_HEADER, PackageListOffset) == 0x28u, "PackageListOffset");
_Static_assert(offsetof(Z_EX2_HEADER, PackageListLength) == 0x2Cu, "PackageListLength");
_Static_assert(offsetof(Z_EX2_HEADER, Reserved4) == 0x2Eu, "Reserved4");

typedef LONG (WINAPI *PFN_SspiUnmarshalAuthIdentityInternal)(
    DWORD, const BYTE *, void **, DWORD *);
typedef LONG (WINAPI *PFN_SspiUnmarshalAuthIdentity)(
    DWORD, const BYTE *, void **);
typedef LONG (WINAPI *PFN_SspiValidateAuthIdentity)(const void *);
typedef LONG (WINAPI *PFN_SspiMarshalAuthIdentity)(
    const void *, DWORD *, BYTE **);
typedef VOID (WINAPI *PFN_SspiFreeAuthIdentity)(void *);
typedef VOID (WINAPI *PFN_SspiLocalFree)(void *);

typedef struct {
    PFN_SspiUnmarshalAuthIdentityInternal unmarshal_internal;
    PFN_SspiUnmarshalAuthIdentity         unmarshal_public;
    PFN_SspiValidateAuthIdentity          validate;
    PFN_SspiMarshalAuthIdentity           marshal;
    PFN_SspiFreeAuthIdentity              free_id;
    PFN_SspiLocalFree                     local_free;
} SspiApi;

static void wr_u16(void *dst, WORD val) {
    memcpy(dst, &val, sizeof(val));
}

static void wr_u32(void *dst, DWORD val) {
    memcpy(dst, &val, sizeof(val));
}

static DWORD rd_u32(const void *src) {
    DWORD val = 0u;
    memcpy(&val, src, sizeof(val));
    return val;
}

static void wr_ptr(void *dst, void *val) {
    memcpy(dst, &val, sizeof(val));
}

static void *rd_ptr(const void *src) {
    void *val = NULL;
    memcpy(&val, src, sizeof(val));
    return val;
}

static int is_reject_status(LONG st) {
    return st == Z_SEC_E_INVALID_TOKEN || st == Z_SEC_E_INVALID_PARAMETER;
}

static int all_eq_byte(const BYTE *buf, size_t n, BYTE expected) {
    for (size_t i = 0u; i < n; i++) {
        if (buf[i] != expected) return 0;
    }
    return 1;
}

static void fill_utf16_pattern(BYTE *dst, DWORD byte_len, WCHAR base_ch, WORD span) {
    DWORD count = byte_len / 2u;
    for (DWORD i = 0u; i < count; i++) {
        WCHAR ch = (WCHAR)(base_ch + (WCHAR)(i % span));
        wr_u16(dst + i * 2u, ch);
    }
}

/* Build a valid EX2 blob with contiguous UTF-16LE fields immediately after the
 * 48-byte header, zero reserved padding, zero packed field, and no NULs. */
static DWORD build_ex2(
    BYTE *dst,
    size_t cap,
    DWORD flags,
    const WCHAR *user,
    const WCHAR *domain,
    const WCHAR *pkg
) {
    if (cap < Z_EX2_HEADER_LEN) return 0u;

    Z_EX2_HEADER hdr;
    memset(&hdr, 0, sizeof(hdr));
    hdr.Version = Z_EX2_VERSION;
    hdr.cbHeaderLength = Z_EX2_HEADER_LEN;
    hdr.Flags = flags;

    DWORD pos = Z_EX2_HEADER_LEN;
    if (user != NULL && user[0] != L'\0') {
        size_t bytes = wcslen(user) * sizeof(WCHAR);
        if (bytes > 0xFFFFu || pos + bytes > cap) return 0u;
        hdr.UserOffset = pos;
        hdr.UserLength = (WORD)bytes;
        memcpy(dst + pos, user, bytes);
        pos += (DWORD)bytes;
    }
    if (domain != NULL && domain[0] != L'\0') {
        size_t bytes = wcslen(domain) * sizeof(WCHAR);
        if (bytes > 0xFFFFu || pos + bytes > cap) return 0u;
        hdr.DomainOffset = pos;
        hdr.DomainLength = (WORD)bytes;
        memcpy(dst + pos, domain, bytes);
        pos += (DWORD)bytes;
    }
    if (pkg != NULL && pkg[0] != L'\0') {
        size_t bytes = wcslen(pkg) * sizeof(WCHAR);
        if (bytes > 0xFFFFu || pos + bytes > cap) return 0u;
        hdr.PackageListOffset = pos;
        hdr.PackageListLength = (WORD)bytes;
        memcpy(dst + pos, pkg, bytes);
        pos += (DWORD)bytes;
    }

    hdr.cbStructureLength = pos;
    memcpy(dst, &hdr, sizeof(hdr));
    return pos;
}

/* Build a large contiguous UTF-16LE EX2 blob of exact total_len (even, >= 48)
 * split evenly across User, Domain, and PackageList (zero packed field). */
static int build_sized_ex2(BYTE *dst, DWORD total_len, DWORD flags) {
    if (total_len < Z_EX2_HEADER_LEN || (total_len & 1u) != 0u) return 0;
    DWORD payload = total_len - Z_EX2_HEADER_LEN;
    DWORD user_len = payload >= 24000u ? 24000u : payload;
    DWORD rem = payload - user_len;
    DWORD domain_len = rem >= 24000u ? 24000u : rem;
    DWORD pkg_len = rem - domain_len;
    if (user_len > 0xFFFFu || domain_len > 0xFFFFu || pkg_len > 0xFFFFu) return 0;

    Z_EX2_HEADER hdr;
    memset(&hdr, 0, sizeof(hdr));
    hdr.Version = Z_EX2_VERSION;
    hdr.cbHeaderLength = Z_EX2_HEADER_LEN;
    hdr.cbStructureLength = total_len;
    hdr.Flags = flags;

    DWORD pos = Z_EX2_HEADER_LEN;
    if (user_len != 0u) {
        hdr.UserOffset = pos;
        hdr.UserLength = (WORD)user_len;
        fill_utf16_pattern(dst + pos, user_len, L'a', 26u);
        pos += user_len;
    }
    if (domain_len != 0u) {
        hdr.DomainOffset = pos;
        hdr.DomainLength = (WORD)domain_len;
        fill_utf16_pattern(dst + pos, domain_len, L'A', 26u);
        pos += domain_len;
    }
    if (pkg_len != 0u) {
        hdr.PackageListOffset = pos;
        hdr.PackageListLength = (WORD)pkg_len;
        fill_utf16_pattern(dst + pos, pkg_len, L'0', 10u);
        pos += pkg_len;
    }
    if (pos != total_len) return 0;

    memcpy(dst, &hdr, sizeof(hdr));
    return 1;
}

static int verify_unmarshal_roundtrip(
    const SspiApi *api,
    const BYTE *input,
    DWORD len,
    int with_opt_len
) {
    void *id = (void *)(uintptr_t)0x56801111ULL;
    DWORD out_len = 0x56802222u;
    LONG st = api->unmarshal_internal(len, input, &id, with_opt_len ? &out_len : NULL);
    CHECK(st == Z_SEC_E_OK);
    CHECK(id != NULL && (const BYTE *)id != input);
    if (with_opt_len) {
        CHECK(out_len == len);
    } else {
        CHECK(out_len == 0x56802222u);
    }
    CHECK(LocalSize((HLOCAL)id) == (SIZE_T)len + 2u);
    const BYTE *copy = (const BYTE *)id;
    CHECK(memcmp(copy, input, len) == 0);
    CHECK(copy[len] == 0u && copy[len + 1u] == 0u);
    CHECK(api->validate(id) == Z_SEC_E_OK);

    DWORD wire_len = 0x56803333u;
    BYTE *wire = (BYTE *)(uintptr_t)0x56804444ULL;
    CHECK(api->marshal(id, &wire_len, &wire) == Z_SEC_E_OK);
    CHECK(wire != NULL && wire != copy && wire_len == len);
    CHECK(memcmp(wire, input, len) == 0);

    void *rt = (void *)(uintptr_t)0x56805555ULL;
    DWORD rt_len = 0x56806666u;
    CHECK(api->unmarshal_internal(wire_len, wire, &rt, &rt_len) == Z_SEC_E_OK);
    CHECK(rt != NULL && rt != id && (const BYTE *)rt != wire);
    CHECK(rt_len == len);
    CHECK(LocalSize((HLOCAL)rt) == (SIZE_T)len + 2u);
    const BYTE *rt_bytes = (const BYTE *)rt;
    CHECK(memcmp(rt_bytes, input, len) == 0);
    CHECK(rt_bytes[len] == 0u && rt_bytes[len + 1u] == 0u);
    CHECK(api->validate(rt) == Z_SEC_E_OK);

    api->local_free(wire);
    api->free_id(rt);
    api->free_id(id);
    return 0;
}

static int expect_invalid_token(const SspiApi *api, DWORD len, const BYTE *input) {
    void *out = (void *)(uintptr_t)0x5680AAAAULL;
    DWORD opt_len = 0x5680BBBBu;
    LONG st = api->unmarshal_internal(len, input, &out, &opt_len);
    CHECK(st == Z_SEC_E_INVALID_TOKEN);
    CHECK(out == NULL);
    CHECK(opt_len == 0x5680BBBBu);

    out = (void *)(uintptr_t)0x5680CCCCULL;
    st = api->unmarshal_internal(len, input, &out, NULL);
    CHECK(st == Z_SEC_E_INVALID_TOKEN);
    CHECK(out == NULL);
    return 0;
}

int main(void) {
    CHECK(sizeof(void *) == 8u && sizeof(DWORD) == 4u && sizeof(WORD) == 2u);

    /* 1. Dynamic resolution from sspicli.dll. */
    HMODULE sspi = LoadLibraryW(L"sspicli.dll");
    CHECK(sspi != NULL);

    SspiApi api;
    api.unmarshal_internal = (PFN_SspiUnmarshalAuthIdentityInternal)(void *)
        GetProcAddress(sspi, "SspiUnmarshalAuthIdentityInternal");
    api.unmarshal_public = (PFN_SspiUnmarshalAuthIdentity)(void *)
        GetProcAddress(sspi, "SspiUnmarshalAuthIdentity");
    api.validate = (PFN_SspiValidateAuthIdentity)(void *)
        GetProcAddress(sspi, "SspiValidateAuthIdentity");
    api.marshal = (PFN_SspiMarshalAuthIdentity)(void *)
        GetProcAddress(sspi, "SspiMarshalAuthIdentity");
    api.free_id = (PFN_SspiFreeAuthIdentity)(void *)
        GetProcAddress(sspi, "SspiFreeAuthIdentity");
    api.local_free = (PFN_SspiLocalFree)(void *)
        GetProcAddress(sspi, "SspiLocalFree");

    CHECK(api.unmarshal_internal != NULL);
    CHECK(api.unmarshal_public != NULL);
    CHECK(api.validate != NULL);
    CHECK(api.marshal != NULL);
    CHECK(api.free_id != NULL);
    CHECK(api.local_free != NULL);
    CHECK((void *)api.unmarshal_internal != (void *)api.unmarshal_public);
    CHECK((void *)api.unmarshal_internal != (void *)api.validate);
    CHECK((void *)api.unmarshal_internal != (void *)api.marshal);
    CHECK((void *)api.unmarshal_internal != (void *)api.free_id);

    /* Freeing NULL must be a safe no-op. */
    api.free_id(NULL);

    /* 2. Supported EX2 cases: version 0x201, 48-byte header, flags 2 and 6,
     *    zero reserved padding, zero packed field, contiguous UTF-16 text. */
    static const struct {
        DWORD        flags;
        const WCHAR *user;
        const WCHAR *domain;
        const WCHAR *pkg;
    } pos_cases[] = {
        { Z_FLAG_UNICODE,            L"synth_user",   L"synth.local",   L"Negotiate" },
        { Z_FLAG_UNICODE_MARSHALLED, L"synth_user",   L"synth.local",   L"Negotiate" },
        { Z_FLAG_UNICODE,            L"u\x00E9_01",   L"d\x03A9.test",  L"pkg\x2605" },
        { Z_FLAG_UNICODE_MARSHALLED, L"only_user",    NULL,             NULL },
        { Z_FLAG_UNICODE,            NULL,            L"only.domain",   NULL },
        { Z_FLAG_UNICODE_MARSHALLED, NULL,            NULL,             L"NegoExtender" },
        { Z_FLAG_UNICODE,            L"pair_u",       L"pair.d",        NULL },
        { Z_FLAG_UNICODE_MARSHALLED, L"pair_u",       NULL,             L"Kerberos" },
        { Z_FLAG_UNICODE,            NULL,            L"pair.d",        L"NTLM" },
        { Z_FLAG_UNICODE,            NULL,            NULL,             NULL },
        { Z_FLAG_UNICODE_MARSHALLED, NULL,            NULL,             NULL },
    };

    BYTE blob[256];
    for (size_t i = 0u; i < sizeof(pos_cases) / sizeof(pos_cases[0]); i++) {
        memset(blob, 0xEE, sizeof(blob));
        DWORD len = build_ex2(
            blob, sizeof(blob),
            pos_cases[i].flags,
            pos_cases[i].user,
            pos_cases[i].domain,
            pos_cases[i].pkg);
        CHECK(len >= Z_EX2_HEADER_LEN && len <= Z_EX2_MAX_LEN);
        if (verify_unmarshal_roundtrip(&api, blob, len, 1) != 0) return 1;
        if (verify_unmarshal_roundtrip(&api, blob, len, 0) != 0) return 1;
    }

    /* Public 3-arg SspiUnmarshalAuthIdentity also accepts the supported EX2 blob. */
    BYTE primary_ref[256];
    DWORD primary_len = build_ex2(
        primary_ref, sizeof(primary_ref),
        Z_FLAG_UNICODE_MARSHALLED,
        L"synth_user", L"synth.local", L"Negotiate");
    CHECK(primary_len == Z_EX2_HEADER_LEN + 20u + 22u + 18u);
    {
        void *pub_id = (void *)(uintptr_t)0x56807777ULL;
        CHECK(api.unmarshal_public(primary_len, primary_ref, &pub_id) == Z_SEC_E_OK);
        CHECK(pub_id != NULL && (const BYTE *)pub_id != primary_ref);
        CHECK(LocalSize((HLOCAL)pub_id) >= primary_len);
        CHECK(memcmp(pub_id, primary_ref, primary_len) == 0);
        CHECK(api.validate(pub_id) == Z_SEC_E_OK);
        api.free_id(pub_id);
    }

    /* 3. Output independence from input buffer and between separate calls. */
    {
        BYTE mutable_in[256];
        memcpy(mutable_in, primary_ref, primary_len);

        void *id1 = NULL;
        void *id2 = NULL;
        DWORD len1 = 0u;
        DWORD len2 = 0u;
        CHECK(api.unmarshal_internal(primary_len, mutable_in, &id1, &len1) == Z_SEC_E_OK);
        CHECK(api.unmarshal_internal(primary_len, mutable_in, &id2, &len2) == Z_SEC_E_OK);
        CHECK(id1 != NULL && id2 != NULL && id1 != id2);
        CHECK(len1 == primary_len && len2 == primary_len);
        CHECK(LocalSize((HLOCAL)id1) == (SIZE_T)primary_len + 2u);
        CHECK(LocalSize((HLOCAL)id2) == (SIZE_T)primary_len + 2u);

        /* Clobber caller input after unmarshaling; both outputs stay intact. */
        memset(mutable_in, 0xCC, primary_len);
        const BYTE *b1 = (const BYTE *)id1;
        BYTE *b2 = (BYTE *)id2;
        CHECK(memcmp(b1, primary_ref, primary_len) == 0);
        CHECK(b1[primary_len] == 0u && b1[primary_len + 1u] == 0u);
        CHECK(memcmp(b2, primary_ref, primary_len) == 0);
        CHECK(b2[primary_len] == 0u && b2[primary_len + 1u] == 0u);

        /* Mutate a synthetic UTF-16 character inside id2; id1 stays untouched. */
        WCHAR mutated_ch = L'S';
        wr_u16(b2 + Z_EX2_HEADER_LEN, mutated_ch);
        CHECK(memcmp(b1, primary_ref, primary_len) == 0);
        CHECK(api.validate(id1) == Z_SEC_E_OK);
        CHECK(api.validate(id2) == Z_SEC_E_OK);

        DWORD m_len = 0u;
        BYTE *m_wire = NULL;
        CHECK(api.marshal(id2, &m_len, &m_wire) == Z_SEC_E_OK);
        CHECK(m_len == primary_len && m_wire != NULL);
        CHECK(memcmp(m_wire, b2, primary_len) == 0);
        CHECK(memcmp(m_wire, primary_ref, primary_len) != 0);
        api.local_free(m_wire);

        api.free_id(id1);
        api.free_id(id2);
    }

    /* 4. Odd-aligned (+1 and +3) input, primary output, and optionalLen with canaries. */
    {
        BYTE raw_in[256];
        BYTE raw_out[sizeof(void *) + 4u];
        BYTE raw_len[sizeof(DWORD) + 4u];

        const size_t offsets[2] = { 1u, 3u };
        const DWORD flags_list[2] = { Z_FLAG_UNICODE, Z_FLAG_UNICODE_MARSHALLED };
        for (size_t k = 0u; k < 2u; k++) {
            size_t off = offsets[k];
            memset(raw_in, 0x5A, sizeof(raw_in));
            memset(raw_out, 0xA5, sizeof(raw_out));
            memset(raw_len, 0xC3, sizeof(raw_len));

            DWORD len = build_ex2(
                raw_in + off, sizeof(raw_in) - off - 1u,
                flags_list[k],
                L"odd_user", L"odd.local", L"Negotiate");
            CHECK(len > Z_EX2_HEADER_LEN);
            CHECK(all_eq_byte(raw_in, off, 0x5Au));
            CHECK(raw_in[off + len] == 0x5Au);

            void **odd_out = (void **)(void *)(raw_out + off);
            DWORD *odd_len = (DWORD *)(void *)(raw_len + off);
            wr_ptr(odd_out, (void *)(uintptr_t)0x1122334455667788ULL);
            wr_u32(odd_len, 0x99887766u);

            CHECK(api.unmarshal_internal(len, raw_in + off, odd_out, odd_len) == Z_SEC_E_OK);
            CHECK(all_eq_byte(raw_out, off, 0xA5u));
            CHECK(all_eq_byte(raw_out + off + sizeof(void *), sizeof(raw_out) - off - sizeof(void *), 0xA5u));
            CHECK(all_eq_byte(raw_len, off, 0xC3u));
            CHECK(all_eq_byte(raw_len + off + sizeof(DWORD), sizeof(raw_len) - off - sizeof(DWORD), 0xC3u));

            void *got_id = rd_ptr(odd_out);
            DWORD got_len = rd_u32(odd_len);
            CHECK(got_id != NULL && (const BYTE *)got_id != raw_in + off);
            CHECK(got_len == len);
            CHECK(LocalSize((HLOCAL)got_id) == (SIZE_T)len + 2u);
            const BYTE *got_bytes = (const BYTE *)got_id;
            CHECK(memcmp(got_bytes, raw_in + off, len) == 0);
            CHECK(got_bytes[len] == 0u && got_bytes[len + 1u] == 0u);
            CHECK(api.validate(got_id) == Z_SEC_E_OK);

            DWORD rt_wire_len = 0u;
            BYTE *rt_wire = NULL;
            CHECK(api.marshal(got_id, &rt_wire_len, &rt_wire) == Z_SEC_E_OK);
            CHECK(rt_wire != NULL && rt_wire_len == len && memcmp(rt_wire, raw_in + off, len) == 0);
            api.local_free(rt_wire);
            api.free_id(got_id);

            /* Odd pointers with optionalLen == NULL. */
            wr_ptr(odd_out, (void *)(uintptr_t)0x2233445566778899ULL);
            CHECK(api.unmarshal_internal(len, raw_in + off, odd_out, NULL) == Z_SEC_E_OK);
            got_id = rd_ptr(odd_out);
            CHECK(got_id != NULL && LocalSize((HLOCAL)got_id) == (SIZE_T)len + 2u);
            CHECK(memcmp(got_id, raw_in + off, len) == 0);
            CHECK(((const BYTE *)got_id)[len] == 0u && ((const BYTE *)got_id)[len + 1u] == 0u);
            api.free_id(got_id);

            /* Odd pointers on rejection: primary output cleared, size untouched, canaries intact. */
            wr_u32(raw_in + off, 0x00000202u); /* unknown version */
            wr_ptr(odd_out, (void *)(uintptr_t)0x33445566778899AAULL);
            wr_u32(odd_len, 0x77665544u);
            CHECK(api.unmarshal_internal(len, raw_in + off, odd_out, odd_len) == Z_SEC_E_INVALID_TOKEN);
            CHECK(rd_ptr(odd_out) == NULL);
            CHECK(rd_u32(odd_len) == 0x77665544u);
            CHECK(all_eq_byte(raw_out, off, 0xA5u));
            CHECK(all_eq_byte(raw_out + off + sizeof(void *), sizeof(raw_out) - off - sizeof(void *), 0xA5u));
            CHECK(all_eq_byte(raw_len, off, 0xC3u));
            CHECK(all_eq_byte(raw_len + off + sizeof(DWORD), sizeof(raw_len) - off - sizeof(DWORD), 0xC3u));
        }
    }

    /* 5. Rejection tests: SEC_E_INVALID_TOKEN (0x80090308), *out cleared,
     *    *optionalLen untouched (no packed or protected data). */
    {
        /* 5a. Short lengths (< 48 bytes) with EX2 version 0x201 header prefix. */
        static const DWORD short_lens[] = { 0u, 1u, 3u, 4u, 43u, 44u, 47u };
        for (size_t i = 0u; i < sizeof(short_lens) / sizeof(short_lens[0]); i++) {
            if (expect_invalid_token(&api, short_lens[i], primary_ref) != 0) return 1;
        }

        /* 5b. Unknown versions. */
        static const DWORD bad_versions[] = { 0x00000000u, 0x00000100u, 0x00000202u, 0xFFFFFFFFu };
        for (size_t i = 0u; i < sizeof(bad_versions) / sizeof(bad_versions[0]); i++) {
            BYTE bad[256];
            memcpy(bad, primary_ref, primary_len);
            wr_u32(bad + offsetof(Z_EX2_HEADER, Version), bad_versions[i]);
            if (expect_invalid_token(&api, primary_len, bad) != 0) return 1;
        }

        /* 5c. Malformed cbHeaderLength and cbStructureLength. */
        {
            BYTE bad[256];

            /* cbHeaderLength < 48 (0 and 47). */
            static const WORD bad_hdr_small[] = { 0u, 47u };
            for (size_t i = 0u; i < sizeof(bad_hdr_small) / sizeof(bad_hdr_small[0]); i++) {
                memcpy(bad, primary_ref, primary_len);
                wr_u16(bad + offsetof(Z_EX2_HEADER, cbHeaderLength), bad_hdr_small[i]);
                if (expect_invalid_token(&api, primary_len, bad) != 0) return 1;
            }

            /* cbHeaderLength > cbStructureLength (52 and 0xFFFF on 48-byte blob). */
            static const WORD bad_hdr_big[] = { 52u, 0xFFFFu };
            for (size_t i = 0u; i < sizeof(bad_hdr_big) / sizeof(bad_hdr_big[0]); i++) {
                DWORD min_len = build_ex2(bad, sizeof(bad), Z_FLAG_UNICODE, NULL, NULL, NULL);
                CHECK(min_len == Z_EX2_HEADER_LEN);
                wr_u16(bad + offsetof(Z_EX2_HEADER, cbHeaderLength), bad_hdr_big[i]);
                if (expect_invalid_token(&api, min_len, bad) != 0) return 1;
            }

            /* cbStructureLength < 48 (0, 47) and cbStructureLength > len (len+1, len+2, MAX). */
            const DWORD bad_sizes[] = { 0u, 47u, primary_len + 1u, primary_len + 2u, 0xFFFFFFFFu };
            for (size_t i = 0u; i < sizeof(bad_sizes) / sizeof(bad_sizes[0]); i++) {
                memcpy(bad, primary_ref, primary_len);
                wr_u32(bad + offsetof(Z_EX2_HEADER, cbStructureLength), bad_sizes[i]);
                if (expect_invalid_token(&api, primary_len, bad) != 0) return 1;
            }

            /* Input len arithmetic overflow / signed-negative values on readable buffer. */
            static const DWORD bad_input_lens[] = { 0x80000000u, 0xFFFFFFFEu, 0xFFFFFFFFu };
            for (size_t i = 0u; i < sizeof(bad_input_lens) / sizeof(bad_input_lens[0]); i++) {
                if (expect_invalid_token(&api, bad_input_lens[i], primary_ref) != 0) return 1;
            }
        }

        /* 5d. Malformed field offset/length bounds and 32-bit unsigned overflow
         *     across User, Domain, and PackageList (PackedCredentials stays 0/0). */
        {
            static const size_t field_offsets[3] = {
                offsetof(Z_EX2_HEADER, UserOffset),
                offsetof(Z_EX2_HEADER, DomainOffset),
                offsetof(Z_EX2_HEADER, PackageListOffset),
            };
            static const size_t field_lengths[3] = {
                offsetof(Z_EX2_HEADER, UserLength),
                offsetof(Z_EX2_HEADER, DomainLength),
                offsetof(Z_EX2_HEADER, PackageListLength),
            };
            const struct {
                DWORD off;
                WORD  len;
            } bad_spans[] = {
                { 0u,          4u },         /* zero offset with non-zero length */
                { 4u,          4u },         /* offset inside header */
                { 46u,         4u },         /* offset inside header tail */
                { 47u,         2u },         /* offset inside header last byte */
                { primary_len + 2u, 2u },    /* offset past cbStructureLength */
                { Z_EX2_HEADER_LEN, (WORD)(primary_len - Z_EX2_HEADER_LEN + 1u) }, /* +1 overrun */
                { Z_EX2_HEADER_LEN, (WORD)(primary_len - Z_EX2_HEADER_LEN + 2u) }, /* +2 overrun */
                { primary_len - 2u, 4u },    /* tail overrun */
                { primary_len,      2u },    /* starts at end with non-zero length */
                { 0xFFFFFFFCu, 8u },         /* 32-bit wrap to 4 */
                { 0xFFFF0030u, 0xFFF0u },    /* 32-bit wrap to 0x20 */
                { 0xFFFF0002u, 0xFFFEu },    /* 32-bit wrap to 0 */
                { 0xFFFFFFFFu, 2u },         /* 32-bit wrap to 1 */
            };

            for (size_t f = 0u; f < 3u; f++) {
                for (size_t c = 0u; c < sizeof(bad_spans) / sizeof(bad_spans[0]); c++) {
                    BYTE bad[256];
                    DWORD base_len = build_ex2(
                        bad, sizeof(bad), Z_FLAG_UNICODE,
                        L"synth_user", L"synth.local", L"Negotiate");
                    CHECK(base_len == primary_len);
                    wr_u32(bad + field_offsets[f], bad_spans[c].off);
                    wr_u16(bad + field_lengths[f], bad_spans[c].len);
                    if (expect_invalid_token(&api, base_len, bad) != 0) return 1;
                }
            }
        }
    }

    /* 6. Near-max 0xFFF7 size boundary: valid 0xFFF6 flush against a 0x4000
     *    PAGE_NOACCESS guard page, and over-limit 0xFFF8 / 0x10000 rejections. */
    {
        BYTE *big_pages = (BYTE *)VirtualAlloc(
            NULL, 6u * Z_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(big_pages != NULL);
        BYTE *big_guard = big_pages + 5u * Z_PAGE_STRIDE;
        DWORD old_prot = 0u;
        CHECK(VirtualProtect(big_guard, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);

        /* Largest even contiguous UTF-16 EX2 <= 0xFFF7 is 0xFFF6, flush at big_guard. */
        const DWORD max_even = Z_EX2_MAX_LEN - 1u; /* 0xFFF6 = 65526 */
        BYTE *edge_big = big_guard - max_even;
        edge_big[-1] = 0x6Du;
        CHECK(build_sized_ex2(edge_big, max_even, Z_FLAG_UNICODE_MARSHALLED));
        if (verify_unmarshal_roundtrip(&api, edge_big, max_even, 1) != 0) return 1;
        if (verify_unmarshal_roundtrip(&api, edge_big, max_even, 0) != 0) return 1;
        CHECK(edge_big[-1] == 0x6Du);

        /* Over-limit sizes > 0xFFF7 (0xFFF8 and 0x10000) in fully readable memory. */
        static const DWORD over_lens[] = { Z_EX2_MAX_LEN + 1u, 0x10000u };
        for (size_t i = 0u; i < sizeof(over_lens) / sizeof(over_lens[0]); i++) {
            CHECK(build_sized_ex2(big_pages, over_lens[i], Z_FLAG_UNICODE));
            if (expect_invalid_token(&api, over_lens[i], big_pages) != 0) return 1;
        }

        CHECK(VirtualFree(big_pages, 0u, MEM_RELEASE) != FALSE);
    }

    /* 7. 0x4000-aligned guard pages for valid edge spans and inaccessible inputs/outputs:
     *    page0 (RW) | page1 (NOACCESS) | page2 (READONLY) | page3 (NOACCESS). */
    {
        BYTE *pages = (BYTE *)VirtualAlloc(
            NULL, 4u * Z_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(pages != NULL);
        BYTE *page0 = pages;
        BYTE *page1 = pages + Z_PAGE_STRIDE;
        BYTE *page2 = pages + 2u * Z_PAGE_STRIDE;
        BYTE *page3 = pages + 3u * Z_PAGE_STRIDE;

        /* Stage PAGE_READONLY inputs before locking page2. */
        BYTE *ro_odd = page2 + 1u;
        BYTE *ro_flush = page3 - primary_len;
        memcpy(ro_odd, primary_ref, primary_len);
        memcpy(ro_flush, primary_ref, primary_len);

        DWORD old_prot = 0u;
        CHECK(VirtualProtect(page1, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);
        CHECK(VirtualProtect(page2, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot) != FALSE);
        CHECK(VirtualProtect(page3, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);

        /* 7a. Positive boundary spans flush against PAGE_NOACCESS. */
        {
            /* RW input flush against page1. */
            BYTE *rw_flush = page1 - primary_len;
            rw_flush[-1] = 0x71u;
            memcpy(rw_flush, primary_ref, primary_len);
            if (verify_unmarshal_roundtrip(&api, rw_flush, primary_len, 1) != 0) return 1;
            CHECK(rw_flush[-1] == 0x71u);

            /* Header-only 48-byte RW input flush against page1. */
            BYTE *rw_min = page1 - Z_EX2_HEADER_LEN;
            rw_min[-1] = 0x72u;
            CHECK(build_ex2(rw_min, Z_EX2_HEADER_LEN, Z_FLAG_UNICODE, NULL, NULL, NULL)
                  == Z_EX2_HEADER_LEN);
            if (verify_unmarshal_roundtrip(&api, rw_min, Z_EX2_HEADER_LEN, 1) != 0) return 1;
            CHECK(rw_min[-1] == 0x72u);

            /* RO odd input + out flush at page1 - 8 + optionalLen flush at page1 - 12. */
            page1[-13] = 0x73u;
            void **edge_out = (void **)(void *)(page1 - sizeof(void *));
            DWORD *edge_len = (DWORD *)(void *)(page1 - sizeof(void *) - sizeof(DWORD));
            wr_ptr(edge_out, (void *)(uintptr_t)0x56800101ULL);
            wr_u32(edge_len, 0x56800202u);
            CHECK(api.unmarshal_internal(primary_len, ro_odd, edge_out, edge_len) == Z_SEC_E_OK);
            CHECK(page1[-13] == 0x73u);
            void *id = rd_ptr(edge_out);
            CHECK(id != NULL && rd_u32(edge_len) == primary_len);
            CHECK(LocalSize((HLOCAL)id) == (SIZE_T)primary_len + 2u);
            CHECK(memcmp(id, primary_ref, primary_len) == 0);
            CHECK(((const BYTE *)id)[primary_len] == 0u && ((const BYTE *)id)[primary_len + 1u] == 0u);
            CHECK(api.validate(id) == Z_SEC_E_OK);
            api.free_id(id);

            /* RO flush input + optionalLen flush at page1 - 4. */
            page1[-5] = 0x74u;
            void **slot_out = (void **)(void *)(page0 + 0x100u);
            DWORD *flush_len = (DWORD *)(void *)(page1 - sizeof(DWORD));
            wr_ptr(slot_out, (void *)(uintptr_t)0x56800303ULL);
            wr_u32(flush_len, 0x56800404u);
            CHECK(api.unmarshal_internal(primary_len, ro_flush, slot_out, flush_len) == Z_SEC_E_OK);
            CHECK(page1[-5] == 0x74u);
            id = rd_ptr(slot_out);
            CHECK(id != NULL && rd_u32(flush_len) == primary_len);
            CHECK(LocalSize((HLOCAL)id) == (SIZE_T)primary_len + 2u);
            CHECK(memcmp(id, primary_ref, primary_len) == 0);
            CHECK(((const BYTE *)id)[primary_len] == 0u && ((const BYTE *)id)[primary_len + 1u] == 0u);
            api.free_id(id);

            /* RO flush input + odd-aligned out flush at page1 - 9 + optionalLen == NULL. */
            page1[-10] = 0x75u;
            page1[-1] = 0x76u;
            void **odd_edge_out = (void **)(void *)(page1 - sizeof(void *) - 1u);
            wr_ptr(odd_edge_out, (void *)(uintptr_t)0x56800505ULL);
            CHECK(api.unmarshal_internal(primary_len, ro_flush, odd_edge_out, NULL) == Z_SEC_E_OK);
            CHECK(page1[-10] == 0x75u && page1[-1] == 0x76u);
            id = rd_ptr(odd_edge_out);
            CHECK(id != NULL && LocalSize((HLOCAL)id) == (SIZE_T)primary_len + 2u);
            CHECK(memcmp(id, primary_ref, primary_len) == 0);
            CHECK(((const BYTE *)id)[primary_len] == 0u && ((const BYTE *)id)[primary_len + 1u] == 0u);
            api.free_id(id);
        }

        /* 7b. Inaccessible inputs: NULL, PAGE_NOACCESS, header straddle,
         *     payload straddle, and final-byte straddle. */
        {
            void *const sentinel_out = (void *)(uintptr_t)0x5680D001ULL;
            const DWORD sentinel_len = 0x5680D002u;
            void *out = NULL;
            DWORD opt_len = 0u;

            /* NULL input with len = 0, 48, primary_len. */
            const DWORD null_lens[] = { 0u, Z_EX2_HEADER_LEN, primary_len };
            for (size_t i = 0u; i < sizeof(null_lens) / sizeof(null_lens[0]); i++) {
                out = sentinel_out;
                opt_len = sentinel_len;
                CHECK(is_reject_status(api.unmarshal_internal(null_lens[i], NULL, &out, &opt_len)));
                CHECK(out == NULL || out == sentinel_out);
                CHECK(opt_len == sentinel_len);
            }

            /* Direct PAGE_NOACCESS input. */
            out = sentinel_out;
            opt_len = sentinel_len;
            CHECK(is_reject_status(api.unmarshal_internal(primary_len, page1, &out, &opt_len)));
            CHECK(out == NULL || out == sentinel_out);
            CHECK(opt_len == sentinel_len);

            out = sentinel_out;
            opt_len = sentinel_len;
            CHECK(is_reject_status(api.unmarshal_internal(Z_EX2_HEADER_LEN, page1, &out, &opt_len)));
            CHECK(out == NULL || out == sentinel_out);
            CHECK(opt_len == sentinel_len);

            /* Header straddling page1 (16 readable bytes + rest in PAGE_NOACCESS). */
            memcpy(page1 - 16u, primary_ref, 16u);
            out = sentinel_out;
            opt_len = sentinel_len;
            CHECK(is_reject_status(api.unmarshal_internal(primary_len, page1 - 16u, &out, &opt_len)));
            CHECK(out == NULL || out == sentinel_out);
            CHECK(opt_len == sentinel_len);

            out = sentinel_out;
            opt_len = sentinel_len;
            CHECK(is_reject_status(api.unmarshal_internal(Z_EX2_HEADER_LEN, page1 - 16u, &out, &opt_len)));
            CHECK(out == NULL || out == sentinel_out);
            CHECK(opt_len == sentinel_len);

            /* Full 48-byte valid header + 4 payload bytes on RW page, remainder in PAGE_NOACCESS. */
            memcpy(page1 - 52u, primary_ref, 52u);
            out = sentinel_out;
            opt_len = sentinel_len;
            CHECK(is_reject_status(api.unmarshal_internal(primary_len, page1 - 52u, &out, &opt_len)));
            CHECK(out == NULL || out == sentinel_out);
            CHECK(opt_len == sentinel_len);

            /* Final single byte of payload crosses into PAGE_NOACCESS. */
            memcpy(page1 - (primary_len - 1u), primary_ref, primary_len - 1u);
            out = sentinel_out;
            opt_len = sentinel_len;
            CHECK(is_reject_status(
                api.unmarshal_internal(primary_len, page1 - (primary_len - 1u), &out, &opt_len)));
            CHECK(out == NULL || out == sentinel_out);
            CHECK(opt_len == sentinel_len);
        }

        /* 7c. Inaccessible primary output (out): NULL, PAGE_NOACCESS, PAGE_READONLY,
         *     and straddling page1 (4 RW + 4 NOACCESS, 7 RW + 1 NOACCESS). */
        {
            const DWORD sentinel_len = 0x5680E001u;
            DWORD opt_len = sentinel_len;

            CHECK(is_reject_status(api.unmarshal_internal(primary_len, ro_flush, NULL, &opt_len)));
            CHECK(opt_len == sentinel_len);

            opt_len = sentinel_len;
            CHECK(is_reject_status(
                api.unmarshal_internal(primary_len, ro_flush, (void **)(void *)page1, &opt_len)));
            CHECK(opt_len == sentinel_len);

            opt_len = sentinel_len;
            CHECK(is_reject_status(
                api.unmarshal_internal(primary_len, ro_flush, (void **)(void *)page2, &opt_len)));
            CHECK(opt_len == sentinel_len);

            memset(page1 - 5u, 0xD7, 5u);
            opt_len = sentinel_len;
            CHECK(is_reject_status(
                api.unmarshal_internal(primary_len, ro_flush, (void **)(void *)(page1 - 4u), &opt_len)));
            CHECK(opt_len == sentinel_len);
            CHECK(all_eq_byte(page1 - 5u, 5u, 0xD7u));

            memset(page1 - 8u, 0xE3, 8u);
            opt_len = sentinel_len;
            CHECK(is_reject_status(
                api.unmarshal_internal(primary_len, ro_flush, (void **)(void *)(page1 - 7u), &opt_len)));
            CHECK(opt_len == sentinel_len);
            CHECK(all_eq_byte(page1 - 8u, 8u, 0xE3u));
        }

        /* 7d. Inaccessible optional fourth output (optionalLen): PAGE_NOACCESS,
         *     PAGE_READONLY, and straddling page1 (2 RW + 2 NOACCESS, 3 RW + 1 NOACCESS). */
        {
            void *const sentinel_out = (void *)(uintptr_t)0x5680F001ULL;
            void *out = sentinel_out;

            CHECK(is_reject_status(
                api.unmarshal_internal(primary_len, ro_flush, &out, (DWORD *)(void *)page1)));
            CHECK(out == NULL || out == sentinel_out);

            out = sentinel_out;
            CHECK(is_reject_status(
                api.unmarshal_internal(primary_len, ro_flush, &out, (DWORD *)(void *)page2)));
            CHECK(out == NULL || out == sentinel_out);

            memset(page1 - 3u, 0xB9, 3u);
            out = sentinel_out;
            CHECK(is_reject_status(
                api.unmarshal_internal(primary_len, ro_flush, &out, (DWORD *)(void *)(page1 - 2u))));
            CHECK(out == NULL || out == sentinel_out);
            CHECK(all_eq_byte(page1 - 3u, 3u, 0xB9u));

            memset(page1 - 4u, 0xC7, 4u);
            out = sentinel_out;
            CHECK(is_reject_status(
                api.unmarshal_internal(primary_len, ro_flush, &out, (DWORD *)(void *)(page1 - 3u))));
            CHECK(out == NULL || out == sentinel_out);
            CHECK(all_eq_byte(page1 - 4u, 4u, 0xC7u));
        }

        CHECK(VirtualFree(pages, 0u, MEM_RELEASE) != FALSE);
    }

    CHECK(FreeLibrary(sspi) != FALSE);
    puts("PASS zero_ex2568");
    return 0;
}
