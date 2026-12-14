// Dynamic Win64 guest test for verified mscorwks.dll declarative-security
// metadata and Authenticode issuer-key-hash exports:
//   GetPermissionRequests
//   TranslateSecurityAttributes
//   _AxlGetIssuerPublicKeyHash
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define HR_CLDB_E_RECORD_NOTFOUND       ((HRESULT)0x80131130L)
#define HR_CORSECATTR_E_NO_PROPERTY     ((HRESULT)0x8013143FL)
#define HR_CORSECATTR_E_TRUNCATED       ((HRESULT)0x80131440L)
#define HR_CORSECATTR_E_BAD_ACTION      ((HRESULT)0x80131442L)
#define HR_CORSECATTR_E_BAD_ACTION_ASM  ((HRESULT)0x80131443L)
#define HR_CORSECATTR_E_BAD_NAME        ((HRESULT)0x80131448L)
#define HR_CORSECATTR_E_ABSTRACT        ((HRESULT)0x80131449L)
#define HR_CERT_E_CHAINING              ((HRESULT)0x800B010AL)

#define G_X509_ASN_ENCODING             0x00000001u
#define G_CERT_STORE_PROV_MEMORY        ((LPCSTR)(uintptr_t)2)
#define G_CERT_STORE_ADD_ALWAYS         4u

#define G_DCL_DEMAND                    2u
#define G_DCL_REQUEST_MINIMUM           8u
#define G_DCL_REQUEST_OPTIONAL          9u
#define G_DCL_REQUEST_REFUSE            10u

#define G_SER_TYPE_PROPERTY             0x54u
#define G_ELEM_TYPE_BOOLEAN             0x02u
#define G_ELEM_TYPE_STRING              0x0Eu
#define G_SER_TYPE_ENUM                 0x55u

typedef struct {
    DWORD       dwErrorIndex;
    DWORD       _pad0;
    const char *pName;
    const void *pScope;
    DWORD       tkAssemblyRef;
    DWORD       _pad1;
    const BYTE *pbValues;
    DWORD       cbValues;
    WORD        wValues;
    WORD        _pad2;
} G_CORSEC_ATTRIBUTE;

typedef struct {
    DWORD                     tkObj;
    DWORD                     dwAction;
    DWORD                     dwAttrCount;
    DWORD                     _pad0;
    const G_CORSEC_ATTRIBUTE *pAttrs;
    void                     *pImport;
    void                     *pAsmImport;
    void                     *pAppDomain;
} G_CORSEC_ATTRSET;

typedef struct {
    USHORT  usMajorVersion;
    USHORT  usMinorVersion;
    USHORT  usBuildNumber;
    USHORT  usRevisionNumber;
    LPWSTR  szLocale;
    ULONG   cbLocale;
    DWORD   _pad0;
    DWORD  *rProcessor;
    ULONG   ulProcessor;
    DWORD   _pad1;
    void   *rOS;
    ULONG   ulOS;
    DWORD   _pad2;
} G_ASSEMBLYMETADATA;

_Static_assert(sizeof(G_CORSEC_ATTRIBUTE) == 0x30, "CORSEC_ATTRIBUTE size");
_Static_assert(offsetof(G_CORSEC_ATTRIBUTE, pName) == 0x08, "CORSEC_ATTRIBUTE.pName");
_Static_assert(offsetof(G_CORSEC_ATTRIBUTE, tkAssemblyRef) == 0x18, "CORSEC_ATTRIBUTE.tkAssemblyRef");
_Static_assert(offsetof(G_CORSEC_ATTRIBUTE, pbValues) == 0x20, "CORSEC_ATTRIBUTE.pbValues");
_Static_assert(offsetof(G_CORSEC_ATTRIBUTE, cbValues) == 0x28, "CORSEC_ATTRIBUTE.cbValues");
_Static_assert(offsetof(G_CORSEC_ATTRIBUTE, wValues) == 0x2C, "CORSEC_ATTRIBUTE.wValues");
_Static_assert(sizeof(G_CORSEC_ATTRSET) == 0x30, "CORSEC_ATTRSET size");
_Static_assert(offsetof(G_CORSEC_ATTRSET, pAttrs) == 0x10, "CORSEC_ATTRSET.pAttrs");
_Static_assert(offsetof(G_CORSEC_ATTRSET, pAsmImport) == 0x20, "CORSEC_ATTRSET.pAsmImport");
_Static_assert(sizeof(G_ASSEMBLYMETADATA) == 0x38, "ASSEMBLYMETADATA size");

typedef HRESULT (WINAPI *fn_GetPermissionRequests)(
    LPCWSTR, BYTE **, DWORD *, BYTE **, DWORD *, BYTE **, DWORD *);
typedef HRESULT (WINAPI *fn_TranslateSecurityAttributes)(
    const G_CORSEC_ATTRSET *, BYTE **, DWORD *, BYTE **, DWORD *, DWORD *);
typedef HRESULT (WINAPI *fn_AxlGetIssuerPublicKeyHash)(const void *, LPWSTR *);
typedef HRESULT (WINAPI *fn_MetaDataGetDispenser)(const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *fn_DispOpenScope)(void *, LPCWSTR, DWORD, const GUID *, void **);
typedef ULONG   (WINAPI *fn_ComRelease)(void *);

typedef void *  (WINAPI *fn_CertCreateCertificateContext)(DWORD, const BYTE *, DWORD);
typedef BOOL    (WINAPI *fn_CertFreeCertificateContext)(void *);
typedef void *  (WINAPI *fn_CertOpenStore)(LPCSTR, DWORD, uintptr_t, DWORD, const void *);
typedef BOOL    (WINAPI *fn_CertCloseStore)(void *, DWORD);
typedef BOOL    (WINAPI *fn_CertAddEncodedCertificateToStore)(void *, DWORD, const BYTE *, DWORD, DWORD, void **);

static const GUID kCLSID_CorMetaDataDispenser =
    {0xe5cb7a31, 0x7512, 0x11d2, {0x89, 0xce, 0x00, 0x80, 0xc7, 0x92, 0xe5, 0xd8}};
static const GUID kIID_IMetaDataDispenserEx =
    {0x31bcfce2, 0xdafb, 0x11d2, {0x9f, 0x81, 0x00, 0xc0, 0x4f, 0x79, 0xa0, 0xa3}};
static const GUID kIID_IMetaDataAssemblyImport =
    {0xee62470b, 0xe94b, 0x424e, {0x9b, 0x7c, 0x2f, 0x00, 0xc9, 0x24, 0x9f, 0x93}};

/* Synthetic Ed25519 Test CA (self-signed; SPKI PublicKey SHA-1 = de3cdd00b6c3e05791a7ba5158fad7ec4b22859c) */
static const BYTE G_TEST_CA_DER[] = {
    0x30, 0x82, 0x01, 0x2F, 0x30, 0x81, 0xE2, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x02, 0x10, 0x00,
    0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06, 0x03, 0x55,
    0x04, 0x03, 0x0C, 0x13, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72, 0x79, 0x20,
    0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0D, 0x32, 0x30, 0x30, 0x31, 0x30,
    0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x18, 0x0F, 0x32, 0x30, 0x39, 0x35, 0x30, 0x31,
    0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06,
    0x03, 0x55, 0x04, 0x03, 0x0C, 0x13, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72,
    0x79, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x2A, 0x30, 0x05, 0x06, 0x03, 0x2B,
    0x65, 0x70, 0x03, 0x21, 0x00, 0xC9, 0xDF, 0xC5, 0xF9, 0x98, 0x74, 0x8D, 0xAC, 0x1F, 0xD1, 0x1A,
    0x1E, 0xEB, 0x8B, 0x3D, 0x7C, 0xB7, 0x3E, 0x2D, 0x94, 0xCC, 0x7B, 0x36, 0xD6, 0xC5, 0x3F, 0x5E,
    0xD3, 0x6D, 0x62, 0x5B, 0x03, 0xA3, 0x42, 0x30, 0x40, 0x30, 0x0F, 0x06, 0x03, 0x55, 0x1D, 0x13,
    0x01, 0x01, 0xFF, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01, 0xFF, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D,
    0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04, 0x03, 0x02, 0x01, 0x06, 0x30, 0x1D, 0x06, 0x03, 0x55, 0x1D,
    0x0E, 0x04, 0x16, 0x04, 0x14, 0xDE, 0x3C, 0xDD, 0x00, 0xB6, 0xC3, 0xE0, 0x57, 0x91, 0xA7, 0xBA,
    0x51, 0x58, 0xFA, 0xD7, 0xEC, 0x4B, 0x22, 0x85, 0x9C, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70,
    0x03, 0x41, 0x00, 0x30, 0x82, 0x52, 0xB8, 0x65, 0x95, 0x78, 0x8F, 0x16, 0xCC, 0x90, 0x9B, 0x53,
    0xAD, 0x3F, 0x06, 0xA0, 0xB8, 0xD3, 0xC3, 0xF1, 0x88, 0xBC, 0xAB, 0xC1, 0xE1, 0x7B, 0xC3, 0x49,
    0x45, 0xBD, 0x18, 0x87, 0x68, 0x69, 0x53, 0x74, 0x9A, 0xB1, 0xA1, 0xF3, 0x3E, 0xBC, 0x1E, 0x29,
    0xFA, 0x49, 0x6D, 0x5E, 0xCD, 0x19, 0x92, 0xB6, 0x4E, 0xE5, 0xEE, 0x68, 0x9C, 0xB4, 0x5F, 0x9E,
    0x0F, 0x5B, 0x04,
};

/* Synthetic Ed25519 Test Leaf signed by G_TEST_CA_DER */
static const BYTE G_TEST_LEAF_DER[] = {
    0x30, 0x82, 0x01, 0x82, 0x30, 0x82, 0x01, 0x34, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x02, 0x10,
    0x01, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06, 0x03,
    0x55, 0x04, 0x03, 0x0C, 0x13, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72, 0x79,
    0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0D, 0x32, 0x30, 0x30, 0x31,
    0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x18, 0x0F, 0x32, 0x30, 0x39, 0x35, 0x30,
    0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x30, 0x1B, 0x31, 0x19, 0x30, 0x17,
    0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x10, 0x74, 0x65, 0x73, 0x74, 0x2E, 0x65, 0x78, 0x61, 0x6D,
    0x70, 0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x30, 0x2A, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70,
    0x03, 0x21, 0x00, 0x64, 0x12, 0x69, 0x0A, 0x76, 0x96, 0x67, 0x9F, 0x8D, 0x7E, 0x53, 0xCE, 0x59,
    0xA0, 0x95, 0x62, 0x95, 0xED, 0xFE, 0xBF, 0xBA, 0xD1, 0xB8, 0xCE, 0x98, 0x10, 0x3C, 0xE7, 0xFE,
    0x3D, 0x15, 0x04, 0xA3, 0x81, 0x96, 0x30, 0x81, 0x93, 0x30, 0x09, 0x06, 0x03, 0x55, 0x1D, 0x13,
    0x04, 0x02, 0x30, 0x00, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04,
    0x03, 0x02, 0x07, 0x80, 0x30, 0x13, 0x06, 0x03, 0x55, 0x1D, 0x25, 0x04, 0x0C, 0x30, 0x0A, 0x06,
    0x08, 0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01, 0x30, 0x21, 0x06, 0x03, 0x55, 0x1D, 0x11,
    0x04, 0x1A, 0x30, 0x18, 0x82, 0x10, 0x74, 0x65, 0x73, 0x74, 0x2E, 0x65, 0x78, 0x61, 0x6D, 0x70,
    0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x87, 0x04, 0x7F, 0x00, 0x00, 0x01, 0x30, 0x1D, 0x06, 0x03,
    0x55, 0x1D, 0x0E, 0x04, 0x16, 0x04, 0x14, 0x13, 0xAF, 0xD3, 0x84, 0xCA, 0xC2, 0x1E, 0xC9, 0x60,
    0x11, 0xE3, 0x10, 0x7F, 0x67, 0x39, 0x27, 0xB5, 0xCF, 0x48, 0x10, 0x30, 0x1F, 0x06, 0x03, 0x55,
    0x1D, 0x23, 0x04, 0x18, 0x30, 0x16, 0x80, 0x14, 0xDE, 0x3C, 0xDD, 0x00, 0xB6, 0xC3, 0xE0, 0x57,
    0x91, 0xA7, 0xBA, 0x51, 0x58, 0xFA, 0xD7, 0xEC, 0x4B, 0x22, 0x85, 0x9C, 0x30, 0x05, 0x06, 0x03,
    0x2B, 0x65, 0x70, 0x03, 0x41, 0x00, 0x6E, 0x85, 0x65, 0xC4, 0x03, 0x91, 0xBC, 0x68, 0x8A, 0x98,
    0xFD, 0xC1, 0xC0, 0x3F, 0x33, 0xA2, 0xEF, 0x34, 0x3F, 0x39, 0xB7, 0x15, 0x6B, 0xFF, 0xD3, 0xEB,
    0xC9, 0xB4, 0xE1, 0x7F, 0xD7, 0x3D, 0x21, 0xC1, 0x27, 0x5C, 0xE9, 0xE2, 0xD5, 0x0C, 0xED, 0xAF,
    0x45, 0x39, 0x22, 0x06, 0x8C, 0x32, 0x4C, 0x68, 0xFD, 0xFB, 0xF5, 0x62, 0xA9, 0x6F, 0x73, 0x38,
    0xBA, 0x01, 0x47, 0x14, 0x74, 0x03,
};

/* Guest-implemented IMetaDataAssemblyImport callback object for TranslateSecurityAttributes */
static DWORD g_guest_asm_ref_calls = 0;
static const BYTE g_guest_cb_pkt[8] = {0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x00, 0x11};

static HRESULT WINAPI guest_asm_qi(void *self, const GUID *riid, void **ppv) {
    (void)riid;
    if (!ppv) return E_POINTER;
    *ppv = self;
    return S_OK;
}
static ULONG WINAPI guest_asm_addref(void *self) { (void)self; return 1; }
static ULONG WINAPI guest_asm_release(void *self) { (void)self; return 1; }
static HRESULT WINAPI guest_asm_get_props(void *self) { (void)self; return E_NOTIMPL; }

static HRESULT WINAPI guest_asm_get_ref_props(
    void *self,
    DWORD mdar,
    const void **ppbPublicKeyOrToken,
    ULONG *pcbPublicKeyOrToken,
    LPWSTR szName,
    ULONG cchName,
    ULONG *pchName,
    G_ASSEMBLYMETADATA *pMetaData,
    const void **ppbHashValue,
    ULONG *pcbHashValue,
    DWORD *pdwAssemblyRefFlags
) {
    (void)self;
    (void)ppbHashValue;
    (void)pcbHashValue;
    ++g_guest_asm_ref_calls;
    if (mdar != 0x23000001u) return HR_CLDB_E_RECORD_NOTFOUND;
    if (ppbPublicKeyOrToken) *ppbPublicKeyOrToken = g_guest_cb_pkt;
    if (pcbPublicKeyOrToken) *pcbPublicKeyOrToken = 8;
    const WCHAR name[] = L"GuestCbAsm";
    ULONG nlen = (ULONG)(sizeof(name) / sizeof(name[0]));
    if (pchName) *pchName = nlen;
    if (szName && cchName >= nlen) {
        memcpy(szName, name, nlen * sizeof(WCHAR));
    }
    if (pMetaData) {
        pMetaData->usMajorVersion = 3;
        pMetaData->usMinorVersion = 4;
        pMetaData->usBuildNumber = 5;
        pMetaData->usRevisionNumber = 6;
        pMetaData->cbLocale = 0;
    }
    if (pdwAssemblyRefFlags) *pdwAssemblyRefFlags = 0;
    return S_OK;
}

static void *g_guest_asm_vtable[5] = {
    (void *)guest_asm_qi,
    (void *)guest_asm_addref,
    (void *)guest_asm_release,
    (void *)guest_asm_get_props,
    (void *)guest_asm_get_ref_props,
};

typedef struct {
    void **vtbl;
} GuestAsmImportObj;

/* Small byte-buffer builder helpers for PE32+ metadata & ECMA-335 named args */
typedef struct {
    BYTE  *buf;
    size_t len;
    size_t cap;
} ByteBuf;

static int bb_push(ByteBuf *b, BYTE v) {
    if (b->len >= b->cap) return 0;
    b->buf[b->len++] = v;
    return 1;
}
static int bb_bytes(ByteBuf *b, const void *src, size_t n) {
    if (b->len + n > b->cap) return 0;
    memcpy(b->buf + b->len, src, n);
    b->len += n;
    return 1;
}
static int bb_u16(ByteBuf *b, uint16_t v) { return bb_bytes(b, &v, 2); }
static int bb_u32(ByteBuf *b, uint32_t v) { return bb_bytes(b, &v, 4); }
static int bb_u64(ByteBuf *b, uint64_t v) { return bb_bytes(b, &v, 8); }
static int bb_align4(ByteBuf *b) {
    while ((b->len & 3u) != 0) {
        if (!bb_push(b, 0)) return 0;
    }
    return 1;
}
static int bb_cuint(ByteBuf *b, uint32_t v) {
    if (v < 0x80u) return bb_push(b, (BYTE)v);
    if (v < 0x4000u) return bb_push(b, (BYTE)((v >> 8) | 0x80u)) && bb_push(b, (BYTE)(v & 0xFFu));
    return bb_push(b, (BYTE)((v >> 24) | 0xC0u))
        && bb_push(b, (BYTE)((v >> 16) & 0xFFu))
        && bb_push(b, (BYTE)((v >> 8) & 0xFFu))
        && bb_push(b, (BYTE)(v & 0xFFu));
}
static int bb_ser_str(ByteBuf *b, const char *s) {
    uint32_t n = (uint32_t)strlen(s);
    return bb_cuint(b, n) && bb_bytes(b, s, n);
}

static uint16_t heap_add_str(ByteBuf *s, const char *txt) {
    uint16_t idx = (uint16_t)s->len;
    bb_bytes(s, txt, strlen(txt) + 1);
    return idx;
}

static uint16_t heap_add_blob(ByteBuf *bl, const void *data, uint32_t len) {
    uint16_t idx = (uint16_t)bl->len;
    bb_cuint(bl, len);
    bb_bytes(bl, data, len);
    return idx;
}

/* Build a minimal valid PE32+ assembly containing optional Assembly, AssemblyRef,
   and DeclSecurity rows, and write it to `path`. */
static int write_pe_fixture(
    LPCWSTR path,
    int with_assembly,
    int with_decl_security,
    const BYTE *min_blob, uint32_t min_len,
    const BYTE *opt_blob, uint32_t opt_len,
    const BYTE *ref_blob, uint32_t ref_len,
    const BYTE *td_blob,  uint32_t td_len
) {
    BYTE str_mem[512], blob_mem[1024], tilde_mem[512], bsjb_mem[2048], pe_mem[4096];
    ByteBuf strings = {str_mem, 0, sizeof(str_mem)};
    ByteBuf blobs   = {blob_mem, 0, sizeof(blob_mem)};
    ByteBuf tilde   = {tilde_mem, 0, sizeof(tilde_mem)};
    ByteBuf bsjb    = {bsjb_mem, 0, sizeof(bsjb_mem)};
    const BYTE guids[16] = {1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16};
    const BYTE ar_pkt[8] = {0x11,0x22,0x33,0x44,0x55,0x66,0x77,0x88};

    bb_push(&strings, 0);
    bb_push(&blobs, 0);

    uint16_t mod_name = heap_add_str(&strings, "Perm86Mod.dll");
    uint16_t td_mod   = heap_add_str(&strings, "<Module>");
    uint16_t td_cls   = heap_add_str(&strings, "PermTarget");
    uint16_t td_ns    = heap_add_str(&strings, "PermNs");
    uint16_t asm_name = with_assembly ? heap_add_str(&strings, "Perm86Probe") : 0;
    uint16_t ar_name  = with_assembly ? heap_add_str(&strings, "CustomSecAsm") : 0;
    uint16_t ar_pk    = with_assembly ? heap_add_blob(&blobs, ar_pkt, 8) : 0;

    uint16_t b_td = 0, b_min = 0, b_opt = 0, b_ref = 0;
    if (with_decl_security) {
        b_td  = heap_add_blob(&blobs, td_blob, td_len);
        b_min = heap_add_blob(&blobs, min_blob, min_len);
        b_opt = heap_add_blob(&blobs, opt_blob, opt_len);
        b_ref = heap_add_blob(&blobs, ref_blob, ref_len);
    }

    uint64_t valid = (1ULL << 0x00) | (1ULL << 0x02);
    if (with_decl_security) valid |= (1ULL << 0x0E);
    if (with_assembly)      valid |= (1ULL << 0x20) | (1ULL << 0x23);
    uint64_t sorted = with_decl_security ? (1ULL << 0x0E) : 0ULL;

    bb_u32(&tilde, 0);
    bb_push(&tilde, 2); bb_push(&tilde, 0); bb_push(&tilde, 0); bb_push(&tilde, 1);
    bb_u64(&tilde, valid);
    bb_u64(&tilde, sorted);
    bb_u32(&tilde, 1); /* Module */
    bb_u32(&tilde, 2); /* TypeDef */
    if (with_decl_security) bb_u32(&tilde, 4); /* DeclSecurity */
    if (with_assembly) { bb_u32(&tilde, 1); bb_u32(&tilde, 1); } /* Assembly + AssemblyRef */

    /* Module row 1 */
    bb_u16(&tilde, 0); bb_u16(&tilde, mod_name); bb_u16(&tilde, 1); bb_u16(&tilde, 0); bb_u16(&tilde, 0);
    /* TypeDef row 1 (<Module>) & row 2 (PermNs.PermTarget) */
    bb_u32(&tilde, 0); bb_u16(&tilde, td_mod); bb_u16(&tilde, 0); bb_u16(&tilde, 0); bb_u16(&tilde, 1); bb_u16(&tilde, 1);
    bb_u32(&tilde, 0x00100001u); bb_u16(&tilde, td_cls); bb_u16(&tilde, td_ns); bb_u16(&tilde, 0); bb_u16(&tilde, 1); bb_u16(&tilde, 1);
    /* DeclSecurity rows sorted ascending by Parent: Assembly RID 1 => 6; TypeDef RID 2 => 8 */
    if (with_decl_security) {
        bb_u16(&tilde, G_DCL_REQUEST_MINIMUM);  bb_u16(&tilde, 6); bb_u16(&tilde, b_min);
        bb_u16(&tilde, G_DCL_REQUEST_OPTIONAL); bb_u16(&tilde, 6); bb_u16(&tilde, b_opt);
        bb_u16(&tilde, G_DCL_REQUEST_REFUSE);   bb_u16(&tilde, 6); bb_u16(&tilde, b_ref);
        bb_u16(&tilde, G_DCL_DEMAND);           bb_u16(&tilde, 8); bb_u16(&tilde, b_td);
    }
    if (with_assembly) {
        /* Assembly row 1 */
        bb_u32(&tilde, 0x8004u);
        bb_u16(&tilde, 2); bb_u16(&tilde, 0); bb_u16(&tilde, 0); bb_u16(&tilde, 0);
        bb_u32(&tilde, 0);
        bb_u16(&tilde, 0); bb_u16(&tilde, asm_name); bb_u16(&tilde, 0);
        /* AssemblyRef row 1: CustomSecAsm v1.2.3.4 PKT 1122334455667788 */
        bb_u16(&tilde, 1); bb_u16(&tilde, 2); bb_u16(&tilde, 3); bb_u16(&tilde, 4);
        bb_u32(&tilde, 0);
        bb_u16(&tilde, ar_pk); bb_u16(&tilde, ar_name); bb_u16(&tilde, 0); bb_u16(&tilde, 0);
    }

    bb_align4(&tilde);
    bb_align4(&strings);
    bb_align4(&blobs);

    const char ver_str[12] = "v2.0.50727";
    const uint32_t hdr_len = 16u + 12u + 4u + (8u + 4u) + (8u + 12u) + (8u + 8u) + (8u + 8u);
    uint32_t off = hdr_len;
    bb_u32(&bsjb, 0x424A5342u); bb_u16(&bsjb, 1); bb_u16(&bsjb, 1); bb_u32(&bsjb, 0);
    bb_u32(&bsjb, 12u); bb_bytes(&bsjb, ver_str, 12);
    bb_u16(&bsjb, 0); bb_u16(&bsjb, 4);

    bb_u32(&bsjb, off); bb_u32(&bsjb, (uint32_t)tilde.len);   bb_bytes(&bsjb, "#~\0\0", 4);            off += (uint32_t)tilde.len;
    bb_u32(&bsjb, off); bb_u32(&bsjb, (uint32_t)strings.len); bb_bytes(&bsjb, "#Strings\0\0\0\0", 12); off += (uint32_t)strings.len;
    bb_u32(&bsjb, off); bb_u32(&bsjb, 16u);                   bb_bytes(&bsjb, "#GUID\0\0\0", 8);       off += 16u;
    bb_u32(&bsjb, off); bb_u32(&bsjb, (uint32_t)blobs.len);   bb_bytes(&bsjb, "#Blob\0\0\0", 8);
    bb_bytes(&bsjb, tilde.buf, tilde.len);
    bb_bytes(&bsjb, strings.buf, strings.len);
    bb_bytes(&bsjb, guids, 16);
    bb_bytes(&bsjb, blobs.buf, blobs.len);

    size_t sec_raw = 0x80u + bsjb.len;
    size_t sec_raw_aligned = ((sec_raw + 0x1FFu) / 0x200u) * 0x200u;
    size_t sec_virt_aligned = ((sec_raw_aligned + 0xFFFu) / 0x1000u) * 0x1000u;
    size_t pe_len = 0x200u + sec_raw_aligned;
    if (pe_len > sizeof(pe_mem)) return 0;
    memset(pe_mem, 0, pe_len);

    pe_mem[0] = 'M'; pe_mem[1] = 'Z';
    *(uint32_t *)(void *)(pe_mem + 0x3C) = 0x80u;
    pe_mem[0x80] = 'P'; pe_mem[0x81] = 'E';
    *(uint16_t *)(void *)(pe_mem + 0x84) = 0x8664u;
    *(uint16_t *)(void *)(pe_mem + 0x86) = 1u;
    *(uint16_t *)(void *)(pe_mem + 0x94) = 0x00F0u;
    *(uint16_t *)(void *)(pe_mem + 0x96) = 0x2022u;
    *(uint16_t *)(void *)(pe_mem + 0x98) = 0x020Bu;
    *(uint64_t *)(void *)(pe_mem + 0x98 + 24) = 0x180000000ULL;
    *(uint32_t *)(void *)(pe_mem + 0x98 + 32) = 0x1000u;
    *(uint32_t *)(void *)(pe_mem + 0x98 + 36) = 0x0200u;
    *(uint32_t *)(void *)(pe_mem + 0x98 + 56) = (uint32_t)(0x1000u + sec_virt_aligned);
    *(uint32_t *)(void *)(pe_mem + 0x98 + 60) = 0x0200u;
    *(uint16_t *)(void *)(pe_mem + 0x98 + 68) = 3u;
    *(uint32_t *)(void *)(pe_mem + 0x98 + 108) = 16u;
    *(uint32_t *)(void *)(pe_mem + 0x98 + 224) = 0x1000u;
    *(uint32_t *)(void *)(pe_mem + 0x98 + 228) = 72u;

    memcpy(pe_mem + 0x188, ".meta", 5);
    *(uint32_t *)(void *)(pe_mem + 0x188 + 8)  = (uint32_t)sec_raw;
    *(uint32_t *)(void *)(pe_mem + 0x188 + 12) = 0x1000u;
    *(uint32_t *)(void *)(pe_mem + 0x188 + 16) = (uint32_t)sec_raw_aligned;
    *(uint32_t *)(void *)(pe_mem + 0x188 + 20) = 0x0200u;
    *(uint32_t *)(void *)(pe_mem + 0x188 + 36) = 0x40000040u;

    *(uint32_t *)(void *)(pe_mem + 0x200) = 72u;
    *(uint16_t *)(void *)(pe_mem + 0x204) = 2u;
    *(uint16_t *)(void *)(pe_mem + 0x206) = 5u;
    *(uint32_t *)(void *)(pe_mem + 0x208) = 0x1080u;
    *(uint32_t *)(void *)(pe_mem + 0x20C) = (uint32_t)bsjb.len;
    *(uint32_t *)(void *)(pe_mem + 0x210) = 1u;
    memcpy(pe_mem + 0x280, bsjb.buf, bsjb.len);

    HANDLE hf = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(hf, pe_mem, (DWORD)pe_len, &written, NULL);
    CloseHandle(hf);
    return ok && written == (DWORD)pe_len;
}

/* Check that a UTF-16LE byte buffer (non-NUL-terminated) contains wide needle */
static int utf16_blob_contains(const BYTE *blob, DWORD cb, LPCWSTR needle) {
    if (!blob || (cb & 1u) != 0) return 0;
    size_t units = cb / 2u;
    WCHAR tmp[2048];
    if (units >= 2048u) return 0;
    memcpy(tmp, blob, cb);
    tmp[units] = 0;
    return wcsstr(tmp, needle) != NULL;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE mscorwks = LoadLibraryW(L"mscorwks.dll");
    HMODULE crypt32  = LoadLibraryW(L"crypt32.dll");
    CHECK(mscorwks != NULL && is_port_builtin(mscorwks));
    CHECK(crypt32  != NULL && is_port_builtin(crypt32));

    fn_GetPermissionRequests pGetPermReq =
        (fn_GetPermissionRequests)(void *)GetProcAddress(mscorwks, "GetPermissionRequests");
    fn_TranslateSecurityAttributes pTranslateSec =
        (fn_TranslateSecurityAttributes)(void *)GetProcAddress(mscorwks, "TranslateSecurityAttributes");
    fn_AxlGetIssuerPublicKeyHash pAxlIssuerHash =
        (fn_AxlGetIssuerPublicKeyHash)(void *)GetProcAddress(mscorwks, "_AxlGetIssuerPublicKeyHash");
    fn_MetaDataGetDispenser pMetaDataGetDispenser =
        (fn_MetaDataGetDispenser)(void *)GetProcAddress(mscorwks, "MetaDataGetDispenser");
    CHECK(pGetPermReq && pTranslateSec && pAxlIssuerHash && pMetaDataGetDispenser);
    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    CHECK(shim && is_port_builtin(shim));
    fn_GetPermissionRequests shim_get =
        (fn_GetPermissionRequests)(void *)GetProcAddress(shim, "GetPermissionRequests");
    fn_TranslateSecurityAttributes shim_translate =
        (fn_TranslateSecurityAttributes)(void *)GetProcAddress(shim, "TranslateSecurityAttributes");
    CHECK(shim_get && shim_translate);

    fn_CertCreateCertificateContext pCertCreate =
        (fn_CertCreateCertificateContext)(void *)GetProcAddress(crypt32, "CertCreateCertificateContext");
    fn_CertFreeCertificateContext pCertFree =
        (fn_CertFreeCertificateContext)(void *)GetProcAddress(crypt32, "CertFreeCertificateContext");
    fn_CertOpenStore pCertOpenStore =
        (fn_CertOpenStore)(void *)GetProcAddress(crypt32, "CertOpenStore");
    fn_CertCloseStore pCertCloseStore =
        (fn_CertCloseStore)(void *)GetProcAddress(crypt32, "CertCloseStore");
    fn_CertAddEncodedCertificateToStore pCertAdd =
        (fn_CertAddEncodedCertificateToStore)(void *)GetProcAddress(crypt32, "CertAddEncodedCertificateToStore");
    CHECK(pCertCreate && pCertFree && pCertOpenStore && pCertCloseStore && pCertAdd);

    HANDLE heap = GetProcessHeap();
    CHECK(heap != NULL);

    /* =====================================================================
     * 1. _AxlGetIssuerPublicKeyHash (positive & negative)
     * ===================================================================== */
    static const WCHAR kExpectedCaHash[] = L"de3cdd00b6c3e05791a7ba5158fad7ec4b22859c";

    /* 1a. Self-signed CA -> issuer is self */
    void *ca_ctx = pCertCreate(G_X509_ASN_ENCODING, G_TEST_CA_DER, (DWORD)sizeof(G_TEST_CA_DER));
    CHECK(ca_ctx != NULL);
    LPWSTR hash_w = NULL;
    CHECK(pAxlIssuerHash(ca_ctx, &hash_w) == S_OK);
    CHECK(hash_w != NULL && wcscmp(hash_w, kExpectedCaHash) == 0);
    CHECK(HeapFree(heap, 0, hash_w));
    pCertFree(ca_ctx);

    /* 1b. CA-issued leaf inside memory store containing CA -> resolves CA issuer */
    void *mem_store = pCertOpenStore(G_CERT_STORE_PROV_MEMORY, 0, 0, 0, NULL);
    CHECK(mem_store != NULL);
    CHECK(pCertAdd(mem_store, G_X509_ASN_ENCODING, G_TEST_CA_DER,
                   (DWORD)sizeof(G_TEST_CA_DER), G_CERT_STORE_ADD_ALWAYS, NULL));
    void *leaf_in_store = NULL;
    CHECK(pCertAdd(mem_store, G_X509_ASN_ENCODING, G_TEST_LEAF_DER,
                   (DWORD)sizeof(G_TEST_LEAF_DER), G_CERT_STORE_ADD_ALWAYS, &leaf_in_store));
    CHECK(leaf_in_store != NULL);
    LPWSTR leaf_issuer_hash = NULL;
    CHECK(pAxlIssuerHash(leaf_in_store, &leaf_issuer_hash) == S_OK);
    CHECK(leaf_issuer_hash != NULL && wcscmp(leaf_issuer_hash, kExpectedCaHash) == 0);
    CHECK(HeapFree(heap, 0, leaf_issuer_hash));
    pCertFree(leaf_in_store);
    pCertCloseStore(mem_store, 0);

    /* 1c. Negative: standalone orphan leaf (not self-signed, missing issuer) -> CERT_E_CHAINING */
    void *orphan_leaf = pCertCreate(G_X509_ASN_ENCODING, G_TEST_LEAF_DER, (DWORD)sizeof(G_TEST_LEAF_DER));
    CHECK(orphan_leaf != NULL);
    LPWSTR orphan_hash = (LPWSTR)(uintptr_t)0x1234;
    CHECK(pAxlIssuerHash(orphan_leaf, &orphan_hash) == HR_CERT_E_CHAINING);
    CHECK(orphan_hash == NULL);
    pCertFree(orphan_leaf);

    /* 1d. Negative: NULL arguments */
    CHECK(pAxlIssuerHash(NULL, &orphan_hash) == E_INVALIDARG);
    CHECK(pAxlIssuerHash(NULL, NULL) == E_INVALIDARG);

    /* =====================================================================
     * 2. GetPermissionRequests (positive & negative on real PE32+ metadata)
     * ===================================================================== */
    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 40);

    WCHAR full_path[MAX_PATH], empty_path[MAX_PATH], noasm_path[MAX_PATH], missing_path[MAX_PATH];
    swprintf(full_path,    MAX_PATH, L"%lsperm86_full.dll",    temp_dir);
    swprintf(empty_path,   MAX_PATH, L"%lsperm86_empty.dll",   temp_dir);
    swprintf(noasm_path,   MAX_PATH, L"%lsperm86_noasm.dll",   temp_dir);
    swprintf(missing_path, MAX_PATH, L"%lsperm86_missing.dll", temp_dir);

    static const WCHAR kMinXml[] = L"<PermissionSet version=\"1\"><IPermission class=\"MinPerm\"/></PermissionSet>";
    static const WCHAR kOptXml[] = L"<PermissionSet version=\"1\"><IPermission class=\"OptPerm\"/></PermissionSet>";
    static const WCHAR kRefXml[] = L"<PermissionSet version=\"1\"><IPermission class=\"RefPerm\"/></PermissionSet>";
    static const WCHAR kTdXml[]  = L"<PermissionSet version=\"1\"><IPermission class=\"TdDemand\"/></PermissionSet>";
    const DWORD min_bytes = (DWORD)(wcslen(kMinXml) * sizeof(WCHAR));
    const DWORD opt_bytes = (DWORD)(wcslen(kOptXml) * sizeof(WCHAR));
    const DWORD ref_bytes = (DWORD)(wcslen(kRefXml) * sizeof(WCHAR));
    const DWORD td_bytes  = (DWORD)(wcslen(kTdXml)  * sizeof(WCHAR));

    CHECK(write_pe_fixture(full_path,  1, 1,
                           (const BYTE *)kMinXml, min_bytes,
                           (const BYTE *)kOptXml, opt_bytes,
                           (const BYTE *)kRefXml, ref_bytes,
                           (const BYTE *)kTdXml,  td_bytes));
    CHECK(write_pe_fixture(empty_path, 1, 0, NULL, 0, NULL, 0, NULL, 0, NULL, 0));
    CHECK(write_pe_fixture(noasm_path, 0, 0, NULL, 0, NULL, 0, NULL, 0, NULL, 0));

    BYTE *pb_min = NULL, *pb_opt = NULL, *pb_ref = NULL;
    DWORD cb_min = 99, cb_opt = 99, cb_ref = 99;

    /* 2a. Positive: extracts Minimal, Optional, Refused; ignores TypeDef Demand */
    CHECK(shim_get(full_path, &pb_min, &cb_min, &pb_opt, &cb_opt, &pb_ref, &cb_ref) == S_OK);
    CHECK(pb_min != NULL && cb_min == min_bytes && memcmp(pb_min, kMinXml, min_bytes) == 0);
    CHECK(pb_opt != NULL && cb_opt == opt_bytes && memcmp(pb_opt, kOptXml, opt_bytes) == 0);
    CHECK(pb_ref != NULL && cb_ref == ref_bytes && memcmp(pb_ref, kRefXml, ref_bytes) == 0);
    CHECK(HeapFree(heap, 0, pb_min));
    CHECK(HeapFree(heap, 0, pb_opt));
    CHECK(HeapFree(heap, 0, pb_ref));

    /* 2b. Positive: assembly without DeclSecurity rows -> S_OK, all NULL/0 */
    CHECK(pGetPermReq(empty_path, &pb_min, &cb_min, &pb_opt, &cb_opt, &pb_ref, &cb_ref) == S_OK);
    CHECK(pb_min == NULL && cb_min == 0);
    CHECK(pb_opt == NULL && cb_opt == 0);
    CHECK(pb_ref == NULL && cb_ref == 0);

    /* 2c. Negative: netmodule without Assembly table -> CLDB_E_RECORD_NOTFOUND */
    CHECK(pGetPermReq(noasm_path, &pb_min, &cb_min, &pb_opt, &cb_opt, &pb_ref, &cb_ref)
          == HR_CLDB_E_RECORD_NOTFOUND);

    /* 2d. Negative: missing file, NULL path, empty path, NULL out ptr */
    CHECK(FAILED(pGetPermReq(missing_path, &pb_min, &cb_min, &pb_opt, &cb_opt, &pb_ref, &cb_ref)));
    CHECK(pGetPermReq(NULL, &pb_min, &cb_min, &pb_opt, &cb_opt, &pb_ref, &cb_ref) == E_INVALIDARG);
    CHECK(pGetPermReq(L"", &pb_min, &cb_min, &pb_opt, &cb_opt, &pb_ref, &cb_ref) == E_INVALIDARG);
    CHECK(pGetPermReq(full_path, NULL, &cb_min, &pb_opt, &cb_opt, &pb_ref, &cb_ref) == E_POINTER);
    CHECK(pGetPermReq(full_path, &pb_min, &cb_min, &pb_min, &cb_opt, &pb_ref, &cb_ref) == E_POINTER);

    /* =====================================================================
     * 3. TranslateSecurityAttributes (positive & negative + guest callbacks)
     * ===================================================================== */
    BYTE *pb_out = NULL, *pb_nc = NULL;
    DWORD cb_out = 0, cb_nc = 0;

    /* 3a. Positive: mixed CAS (SecurityPermissionAttribute Flags enum + bool) & Non-CAS (PrincipalPermissionAttribute) */
    BYTE sec_val_mem[256], prin_val_mem[256];
    ByteBuf sec_vals  = {sec_val_mem, 0, sizeof(sec_val_mem)};
    ByteBuf prin_vals = {prin_val_mem, 0, sizeof(prin_val_mem)};

    CHECK(bb_push(&sec_vals, G_SER_TYPE_PROPERTY));
    CHECK(bb_push(&sec_vals, G_SER_TYPE_ENUM));
    CHECK(bb_ser_str(&sec_vals, "System.Security.Permissions.SecurityPermissionFlag"));
    CHECK(bb_ser_str(&sec_vals, "Flags"));
    CHECK(bb_u32(&sec_vals, 0x0002u)); /* UnmanagedCode */
    CHECK(bb_push(&sec_vals, G_SER_TYPE_PROPERTY));
    CHECK(bb_push(&sec_vals, G_ELEM_TYPE_BOOLEAN));
    CHECK(bb_ser_str(&sec_vals, "Execution"));
    CHECK(bb_push(&sec_vals, 1));

    CHECK(bb_push(&prin_vals, G_SER_TYPE_PROPERTY));
    CHECK(bb_push(&prin_vals, G_ELEM_TYPE_STRING));
    CHECK(bb_ser_str(&prin_vals, "Name"));
    CHECK(bb_ser_str(&prin_vals, "Bob"));
    CHECK(bb_push(&prin_vals, G_SER_TYPE_PROPERTY));
    CHECK(bb_push(&prin_vals, G_ELEM_TYPE_STRING));
    CHECK(bb_ser_str(&prin_vals, "Role"));
    CHECK(bb_ser_str(&prin_vals, "Auditors"));

    G_CORSEC_ATTRIBUTE mixed_attrs[2];
    memset(mixed_attrs, 0, sizeof(mixed_attrs));
    mixed_attrs[0].dwErrorIndex = 11;
    mixed_attrs[0].pName = "System.Security.Permissions.SecurityPermissionAttribute";
    mixed_attrs[0].pbValues = sec_vals.buf;
    mixed_attrs[0].cbValues = (DWORD)sec_vals.len;
    mixed_attrs[0].wValues = 2;

    mixed_attrs[1].dwErrorIndex = 22;
    mixed_attrs[1].pName = "System.Security.Permissions.PrincipalPermissionAttribute";
    mixed_attrs[1].pbValues = prin_vals.buf;
    mixed_attrs[1].cbValues = (DWORD)prin_vals.len;
    mixed_attrs[1].wValues = 2;

    G_CORSEC_ATTRSET pset;
    memset(&pset, 0, sizeof(pset));
    pset.tkObj = 0x06000001u;
    pset.dwAction = G_DCL_DEMAND;
    pset.dwAttrCount = 2;
    pset.pAttrs = mixed_attrs;

    DWORD err_idx = 0xCAFEBABEu;
    CHECK(shim_translate(&pset, &pb_out, &cb_out, &pb_nc, &cb_nc, &err_idx) == S_OK);
    CHECK(err_idx == 0xCAFEBABEu);
    CHECK(pb_out != NULL && cb_out > 0);
    CHECK(pb_nc  != NULL && cb_nc  > 0);
    CHECK(utf16_blob_contains(pb_out, cb_out, L"System.Security.Permissions.SecurityPermission"));
    CHECK(utf16_blob_contains(pb_out, cb_out, L"Flags=\"UnmanagedCode, Execution\""));
    CHECK(utf16_blob_contains(pb_nc,  cb_nc,  L"System.Security.Permissions.PrincipalPermission"));
    CHECK(utf16_blob_contains(pb_nc,  cb_nc,  L"ID=\"Bob\""));
    CHECK(utf16_blob_contains(pb_nc,  cb_nc,  L"Role=\"Auditors\""));
    CHECK(HeapFree(heap, 0, pb_out));
    CHECK(HeapFree(heap, 0, pb_nc));

    /* 3b. Positive: PermissionSetAttribute Unrestricted=true -> Unrestricted="true" */
    BYTE pset_val_mem[64];
    ByteBuf pset_vals = {pset_val_mem, 0, sizeof(pset_val_mem)};
    CHECK(bb_push(&pset_vals, G_SER_TYPE_PROPERTY));
    CHECK(bb_push(&pset_vals, G_ELEM_TYPE_BOOLEAN));
    CHECK(bb_ser_str(&pset_vals, "Unrestricted"));
    CHECK(bb_push(&pset_vals, 1));

    G_CORSEC_ATTRIBUTE unres_attr;
    memset(&unres_attr, 0, sizeof(unres_attr));
    unres_attr.dwErrorIndex = 5;
    unres_attr.pName = "System.Security.Permissions.PermissionSetAttribute";
    unres_attr.pbValues = pset_vals.buf;
    unres_attr.cbValues = (DWORD)pset_vals.len;
    unres_attr.wValues = 1;

    memset(&pset, 0, sizeof(pset));
    pset.tkObj = 0x20000001u;
    pset.dwAction = G_DCL_REQUEST_MINIMUM;
    pset.dwAttrCount = 1;
    pset.pAttrs = &unres_attr;
    CHECK(pTranslateSec(&pset, &pb_out, &cb_out, &pb_nc, &cb_nc, NULL) == S_OK);
    CHECK(pb_out != NULL && cb_out > 0 && pb_nc == NULL && cb_nc == 0);
    CHECK(utf16_blob_contains(pb_out, cb_out, L"Unrestricted=\"true\""));
    CHECK(HeapFree(heap, 0, pb_out));

    /* 3c. Assembly identity does not imply a custom attribute constructor. */
    void *disp = NULL;
    CHECK(pMetaDataGetDispenser(&kCLSID_CorMetaDataDispenser, &kIID_IMetaDataDispenserEx, &disp) == S_OK);
    CHECK(disp != NULL);
    fn_DispOpenScope pOpenScope = (fn_DispOpenScope)(*(void ***)disp)[4];
    void *asm_imp = NULL;
    CHECK(pOpenScope(disp, full_path, 0, &kIID_IMetaDataAssemblyImport, &asm_imp) == S_OK);
    CHECK(asm_imp != NULL);

    BYTE cust_val_mem[128];
    ByteBuf cust_vals = {cust_val_mem, 0, sizeof(cust_val_mem)};
    CHECK(bb_push(&cust_vals, G_SER_TYPE_PROPERTY));
    CHECK(bb_push(&cust_vals, G_ELEM_TYPE_STRING));
    CHECK(bb_ser_str(&cust_vals, "Scope"));
    CHECK(bb_ser_str(&cust_vals, "Vault<1>"));

    G_CORSEC_ATTRIBUTE cust_attr;
    memset(&cust_attr, 0, sizeof(cust_attr));
    cust_attr.dwErrorIndex = 3;
    cust_attr.pName = "CustomSec.VaultPermissionAttribute";
    cust_attr.tkAssemblyRef = 0x23000001u;
    cust_attr.pbValues = cust_vals.buf;
    cust_attr.cbValues = (DWORD)cust_vals.len;
    cust_attr.wValues = 1;

    memset(&pset, 0, sizeof(pset));
    pset.tkObj = 0x20000001u;
    pset.dwAction = G_DCL_REQUEST_MINIMUM;
    pset.dwAttrCount = 1;
    pset.pAttrs = &cust_attr;
    pset.pAsmImport = asm_imp;
    CHECK(pTranslateSec(&pset, &pb_out, &cb_out, &pb_nc, &cb_nc, NULL) == HR_CORSECATTR_E_BAD_NAME);
    CHECK(pb_out == NULL && cb_out == 0 && pb_nc == NULL && cb_nc == 0);

    /* 3d. Guest callback resolves the reference but cannot supply a constructor. */
    GuestAsmImportObj guest_asm_obj = { g_guest_asm_vtable };
    g_guest_asm_ref_calls = 0;
    pset.pAsmImport = &guest_asm_obj;
    CHECK(pTranslateSec(&pset, &pb_out, &cb_out, &pb_nc, &cb_nc, NULL) == HR_CORSECATTR_E_BAD_NAME);
    CHECK(g_guest_asm_ref_calls == 1);
    CHECK(pb_out == NULL && cb_out == 0 && pb_nc == NULL && cb_nc == 0);

    /* 3e. Positive: empty dwAttrCount == 0 -> S_OK, all outputs NULL/0 */
    memset(&pset, 0, sizeof(pset));
    pset.dwAction = G_DCL_DEMAND;
    pset.dwAttrCount = 0;
    CHECK(pTranslateSec(&pset, &pb_out, &cb_out, &pb_nc, &cb_nc, NULL) == S_OK);
    CHECK(pb_out == NULL && cb_out == 0 && pb_nc == NULL && cb_nc == 0);

    /* 3f. Negative paths & *pdwErrorIndex propagation */
    DWORD fail_idx = 0;
    G_CORSEC_ATTRIBUTE bad_attr;

    /* Abstract SecurityAttribute -> CORSECATTR_E_ABSTRACT */
    memset(&bad_attr, 0, sizeof(bad_attr));
    bad_attr.dwErrorIndex = 77;
    bad_attr.pName = "System.Security.Permissions.SecurityAttribute";
    memset(&pset, 0, sizeof(pset));
    pset.tkObj = 0x06000001u;
    pset.dwAction = G_DCL_DEMAND;
    pset.dwAttrCount = 1;
    pset.pAttrs = &bad_attr;
    CHECK(pTranslateSec(&pset, &pb_out, &cb_out, &pb_nc, &cb_nc, &fail_idx) == HR_CORSECATTR_E_ABSTRACT);
    CHECK(fail_idx == 77);

    /* Unknown property -> CORSECATTR_E_NO_PROPERTY */
    BYTE bad_prop_mem[64];
    ByteBuf bad_prop = {bad_prop_mem, 0, sizeof(bad_prop_mem)};
    CHECK(bb_push(&bad_prop, G_SER_TYPE_PROPERTY));
    CHECK(bb_push(&bad_prop, G_ELEM_TYPE_BOOLEAN));
    CHECK(bb_ser_str(&bad_prop, "NoSuchProp"));
    CHECK(bb_push(&bad_prop, 1));
    bad_attr.dwErrorIndex = 88;
    bad_attr.pName = "System.Security.Permissions.SecurityPermissionAttribute";
    bad_attr.pbValues = bad_prop.buf;
    bad_attr.cbValues = (DWORD)bad_prop.len;
    bad_attr.wValues = 1;
    CHECK(pTranslateSec(&pset, &pb_out, &cb_out, &pb_nc, &cb_nc, &fail_idx) == HR_CORSECATTR_E_NO_PROPERTY);
    CHECK(fail_idx == 88);

    /* Truncated pbValues -> CORSECATTR_E_TRUNCATED */
    const BYTE trunc_blob[2] = {G_SER_TYPE_PROPERTY, G_ELEM_TYPE_STRING};
    bad_attr.dwErrorIndex = 91;
    bad_attr.pbValues = trunc_blob;
    bad_attr.cbValues = 2;
    bad_attr.wValues = 1;
    CHECK(pTranslateSec(&pset, &pb_out, &cb_out, &pb_nc, &cb_nc, &fail_idx) == HR_CORSECATTR_E_TRUNCATED);
    CHECK(fail_idx == 91);

    /* Unknown attribute name -> CORSECATTR_E_BAD_NAME */
    memset(&bad_attr, 0, sizeof(bad_attr));
    bad_attr.dwErrorIndex = 44;
    bad_attr.pName = "System.NotASecurityType";
    CHECK(pTranslateSec(&pset, &pb_out, &cb_out, &pb_nc, &cb_nc, &fail_idx) == HR_CORSECATTR_E_BAD_NAME);
    CHECK(fail_idx == 44);

    /* Missing AssemblyRef token -> CLDB_E_RECORD_NOTFOUND */
    memset(&bad_attr, 0, sizeof(bad_attr));
    bad_attr.dwErrorIndex = 55;
    bad_attr.pName = "CustomSec.VaultPermissionAttribute";
    bad_attr.tkAssemblyRef = 0x23000099u;
    pset.pAsmImport = asm_imp;
    CHECK(pTranslateSec(&pset, &pb_out, &cb_out, &pb_nc, &cb_nc, &fail_idx) == HR_CLDB_E_RECORD_NOTFOUND);
    CHECK(fail_idx == 55);

    /* Invalid action & Assembly/action mismatch */
    pset.dwAttrCount = 0;
    pset.pAttrs = NULL;
    pset.dwAction = 0;
    CHECK(pTranslateSec(&pset, &pb_out, &cb_out, &pb_nc, &cb_nc, NULL) == HR_CORSECATTR_E_BAD_ACTION);
    pset.tkObj = 0x20000001u;
    pset.dwAction = G_DCL_DEMAND;
    CHECK(pTranslateSec(&pset, &pb_out, &cb_out, &pb_nc, &cb_nc, NULL) == HR_CORSECATTR_E_BAD_ACTION_ASM);

    /* NULL arguments */
    CHECK(pTranslateSec(NULL, &pb_out, &cb_out, &pb_nc, &cb_nc, NULL) == E_INVALIDARG);
    CHECK(pTranslateSec(&pset, NULL, &cb_out, &pb_nc, &cb_nc, NULL) == E_POINTER);

    ((fn_ComRelease)(*(void ***)asm_imp)[2])(asm_imp);
    ((fn_ComRelease)(*(void ***)disp)[2])(disp);

    DeleteFileW(full_path);
    DeleteFileW(empty_path);
    DeleteFileW(noasm_path);
    FreeLibrary(crypt32);
    FreeLibrary(mscorwks);

    puts("PASS zero_perm86");
    return 0;
}
